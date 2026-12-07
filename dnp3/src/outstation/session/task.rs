// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::outstation::database::DatabaseHandle;
use crate::outstation::database::SilentDatabase;
use crate::outstation::OutstationApplication;
use crate::outstation::OutstationConfig;
use dnp3_core::driver::Input;
use dnp3_core::driver::Output;
use dnp3_core::driver::Receive;
use dnp3_core::driver::ReceiveStep;
use dnp3_core::driver::Transmit;
use dnp3_core::outstation::database::Database;
use dnp3_core::outstation::database::PreparedDatabase;
use dnp3_core::outstation::OutstationTransport;
use std::future::Future;
use std::mem::DropGuard;
use std::ops::ControlFlow;
use std::pin::pin;
use std::sync::Arc;

use tokio::sync::Notify;
use tokio::task::coop::consume_budget;

use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::outstation::OutstationHandle;
use crate::phys::PhysLayer;
use crate::session::io::{read_into, reply_timed_out, write_frames, write_reply};
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;
use dnp3_core::driver::{MonotonicTime, Now};
use dnp3_core::outstation::Outstation;

/// The core the driver runs, over the database its handles share
type Core<A> = Outstation<A, SilentDatabase>;

/// Thin Tokio driver wiring [`Outstation`] to a [`PhysLayer`] and [`DatabaseHandle`].
pub(crate) struct OutstationTask<A: OutstationApplication> {
    core: Core<A>,
    driver: Driver,
}

/// What an outstation session is made from, apart from its transport and handlers: the user's
/// configuration and database, the queue its handle sends to, and its decode level
pub(crate) struct OutstationSetup {
    pub(crate) config: OutstationConfig,
    /// The database the handles share, prepared while the setup owned it, so starting the session
    /// doesn't lock it
    pub(crate) database: PreparedDatabase<SilentDatabase>,
    /// Notified of the changes made through the outstation's database handles
    pub(crate) database_changes: Arc<Notify>,
    pub(crate) messages: RequestReceiver<OutstationMessage>,
    pub(crate) decode_level: DecodeLevel,
}

impl OutstationSetup {
    /// The setup of an outstation with the database of `database`, and the handle that controls it
    pub(crate) fn new(
        config: OutstationConfig,
        database: Database,
        decode_level: DecodeLevel,
    ) -> (Self, OutstationHandle) {
        let handle = DatabaseHandle::share(database);
        let (silent, database_changes) = handle.clone().split();
        // before the handle is published, so the lock this takes is uncontended
        let database = PreparedDatabase::new(silent);
        let (handle, messages) = OutstationHandle::create(handle);
        let setup = Self {
            config,
            database,
            database_changes,
            messages,
            decode_level,
        };
        (setup, handle)
    }
}

impl<A: OutstationApplication> OutstationTask<A> {
    /// The session of `setup`, reaching its master over `transport`
    pub(crate) fn with_transport(
        initial_state: Enabled,
        transport: OutstationTransport,
        setup: OutstationSetup,
        application: A,
    ) -> Self {
        let OutstationSetup {
            config,
            database,
            database_changes,
            messages,
            decode_level,
        } = setup;
        let clock = TokioClock::new();
        let mut core = Outstation::new(&config, transport, database, application, clock.now());
        core.set_decode_level(decode_level.core());
        Self {
            core,
            driver: Driver {
                clock,
                database_changes,
                control: TaskControl {
                    messages,
                    enabled: initial_state,
                    decode_level,
                },
            },
        }
    }

    pub(crate) fn enabled(&self) -> Enabled {
        self.driver.control.enabled
    }

    /// True once shutdown is requested, or every handle is dropped
    pub(crate) fn is_shutdown(&self) -> bool {
        self.driver.control.messages.is_shutdown()
    }

    /// An observer of the shutdown signal, for waits outside the session
    pub(crate) fn shutdown_listener(&self) -> ShutdownListener {
        self.driver.control.messages.listener()
    }

    /// Close and drain the request queue once the task has stopped for good
    pub(crate) async fn finish(self) {
        self.driver.control.messages.close_and_drain().await;
    }

    /// Run the outstation task asynchronously until a `RunError` occurs, with `master` as in
    /// [`Self::run_until`].
    ///
    /// Cancel-safe: dropping this future abandons the session, which tears down exactly as
    /// returning from it does.
    pub(crate) async fn run(
        &mut self,
        io: &mut PhysLayer,
        master: Option<EndpointAddress>,
    ) -> RunError {
        let Err(err) = self
            .run_until(io, master, std::future::pending::<!>())
            .await;
        err
    }

    /// Run a communication session with `master`, or the configured master if `None`, until
    /// either a `RunError` occurs or `cancel` resolves while no input is being handled.
    ///
    /// Writes and idle waits stay cancellable by `cancel` and stop messages, while input that is
    /// being handled always finishes before the session switches connections or shuts down.
    pub(crate) async fn run_until<R, C: Future<Output = R>>(
        &mut self,
        io: &mut PhysLayer,
        master: Option<EndpointAddress>,
        cancel: C,
    ) -> Result<R, RunError> {
        self.core.begin_session(master);
        // the session ends however the run does: an error, the cancellation, or the run dropped
        let mut task = DropGuard::new(self, Self::abandon);
        // declared after the guard, so dropped before the session ends
        let mut cancel = pin!(cancel);
        // each step checks for a shutdown before it polls the core, and a wait checks again before
        // its receive side hands over input it already holds
        loop {
            let OutstationTask { core, driver, .. } = &mut *task;
            if let ControlFlow::Break(val) = driver.step(io, core, &mut cancel).await? {
                return Ok(val);
            }
            // a step can complete without waiting, as when it takes a queued handle message, so
            // a queue that stays ready would keep other tasks on the worker from running
            consume_budget().await;
        }
    }

    /// Process received outstation messages while idle without a session.
    pub(crate) async fn process_next_message(&mut self) -> Result<(), StopReason> {
        self.driver.control.next_message().await
    }

    fn abandon(&mut self) {
        // Re-arm, don't clear: unconfirmed events return to Unselected for re-delivery.
        self.core.abandon();
    }
}

pub(crate) enum OutstationMessage {
    Enable,
    Disable,
    Configuration(ConfigurationChange),
}

pub(crate) enum ConfigurationChange {
    SetDecodeLevel(DecodeLevel),
}

impl From<ConfigurationChange> for OutstationMessage {
    fn from(x: ConfigurationChange) -> Self {
        OutstationMessage::Configuration(x)
    }
}

/// Tokio clock, database notifications, and handle control owned separately from
/// [`Outstation`] so transmit and wait steps can run while borrows into the core are live.
struct Driver {
    clock: TokioClock,
    database_changes: Arc<Notify>,
    control: TaskControl,
}

impl Driver {
    /// Poll the core, write the transmission it offers or run its receive side, and hand it any
    /// input the receive side yields, unless `cancel` resolves first
    async fn step<A: OutstationApplication, R, F: Future<Output = R>>(
        &mut self,
        io: &mut PhysLayer,
        core: &mut Core<A>,
        cancel: F,
    ) -> Result<ControlFlow<R>, RunError> {
        // a level changed while a transmission was written applies from the next one
        core.set_decode_level(self.control.decode_level.core());
        let clock = self.clock;
        let io_step = async {
            // polling the core can run its timers' callbacks, such as a confirm timeout, so a
            // shutdown requested since the last step stops the session first. It's checked inside
            // the race, so a replacing connection still wins
            if self.control.messages.is_shutdown() {
                return Err(RunError::Stop(StopReason::Shutdown));
            }
            match core.poll(now(clock)) {
                Output::Transmit { tx, .. } => {
                    self.transmit(io, tx).await?;
                    Ok(None)
                }
                Output::Wait {
                    receive, deadline, ..
                } => self.wait(io, receive, deadline).await,
            }
        };

        // biased, so a connection that replaces this one wins before the core is polled
        let input = tokio::select! {
            biased;
            val = cancel => return Ok(ControlFlow::Break(val)),
            res = io_step => res?,
        };

        if let Some(input) = input {
            // input the receive side yields is handled at once, outside the race, and runs to
            // completion before switching TCP connections or shutting down
            input.handle(now(clock)).await;
        }

        Ok(ControlFlow::Continue(()))
    }

    /// Write the transmission whose first bytes `tx` offers
    async fn transmit<A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        tx: Transmit<'_, Core<A>>,
    ) -> Result<(), RunError> {
        // a write can block on a peer that stops reading. Biased, so a shutdown or disable already
        // requested writes nothing. Other messages are taken while it waits, and a decode level
        // they change applies to the core from the next transmission. One race covers all the
        // frames of a transmission, which is cheaper than one per frame, and nothing else needs
        // to run between them
        let level = self.control.decode_level.physical;
        let clock = self.clock;
        let write_result = tokio::select! {
            biased;
            stop = self.control.wait_for_stop() => return Err(stop.into()),
            res = write_frames(io, level, move || now(clock), tx) => res,
        };

        write_result?;
        Ok(())
    }

    /// Step the receive token `receive` until it yields input, or until the next handle message,
    /// timer deadline or database change
    ///
    /// Database wakeups are level-triggered hints: returning `Ok(None)` lets the next
    /// `Outstation::poll` re-check whether unsolicited events can be sent.
    async fn wait<'a, A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        mut receive: Receive<'a, Core<A>>,
        deadline: Option<MonotonicTime>,
    ) -> Result<Option<Input<'a, Core<A>>>, RunError> {
        // a message already queued, a requested shutdown, and a deadline already passed go
        // before anything the receive side holds, such as input buffered behind the input just
        // handled. The deadline check matters only if the clock moved since the poll
        if let Some(res) = self.control.next_queued_message() {
            res?;
            return Ok(None);
        }
        if self.clock.has_passed(deadline) {
            return Ok(None);
        }
        let level = self.control.decode_level.physical;
        loop {
            receive = match receive.step() {
                // a reply is finished before anything else: only a stop, a replacing connection
                // (the caller's race), or its wait's deadline ends it, and each ends the
                // connection, so a write cut short is never followed by another. Other messages
                // are taken while it waits. The write goes before the deadline, so a deadline that
                // passed while reading doesn't end a connection whose reply completes at once
                ReceiveStep::Reply { reply, .. } => tokio::select! {
                    biased;
                    stop = self.control.wait_for_stop() => return Err(stop.into()),
                    res = write_reply(io, level, reply) => res?,
                    _ = self.clock.sleep_until(deadline) => return Err(reply_timed_out()),
                },
                // biased, so a handle message, and with it a shutdown, wins over input or a
                // deadline. A dropped read loses nothing: what was read stays in the core
                ReceiveStep::Read { read, .. } => tokio::select! {
                    biased;
                    res = self.control.next_message() => {
                        res?;
                        return Ok(None);
                    }
                    _ = self.clock.sleep_until(deadline) => return Ok(None),
                    res = read_into(io, level, read) => res?,
                    _ = self.database_changes.notified() => return Ok(None),
                },
                ReceiveStep::Input { input, .. } => return Ok(Some(input)),
                ReceiveStep::Close { fault, .. } => return Err(fault.into()),
            };
        }
    }
}

/// The time to pass the core: the outstation never reads the wall time
fn now(clock: TokioClock) -> Now {
    Now::new(clock.now(), None)
}

/// Handle-driven control state kept separate from I/O so `tokio::select!` can borrow it alongside
/// reads and writes.
struct TaskControl {
    messages: RequestReceiver<OutstationMessage>,
    enabled: Enabled,
    decode_level: DecodeLevel,
}

impl TaskControl {
    async fn next_message(&mut self) -> Result<(), StopReason> {
        let message = self.messages.receive().await?;
        self.process(message)
    }

    /// Process the message already queued, if there is one, or fail once shutdown is requested
    fn next_queued_message(&mut self) -> Option<Result<(), StopReason>> {
        match self.messages.try_receive() {
            Ok(message) => Some(self.process(message?)),
            Err(shutdown) => Some(Err(shutdown.into())),
        }
    }

    fn process(&mut self, message: OutstationMessage) -> Result<(), StopReason> {
        match message {
            OutstationMessage::Enable => {
                tracing::info!("enable communication");
                self.enabled = Enabled::Yes;
                Ok(())
            }
            OutstationMessage::Disable => {
                tracing::info!("disable communication");
                self.enabled = Enabled::No;
                Err(StopReason::Disable)
            }
            OutstationMessage::Configuration(ConfigurationChange::SetDecodeLevel(level)) => {
                tracing::info!("decode level changed to: {:?}", level);
                self.decode_level = level;
                Ok(())
            }
        }
    }

    async fn wait_for_stop(&mut self) -> StopReason {
        loop {
            if let Err(stop) = self.next_message().await {
                return stop;
            }
        }
    }
}
