// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::ops::ControlFlow;
use std::pin::pin;
use std::sync::Arc;

use tokio::sync::Notify;

use super::core::{Input, Output, OutstationCore, ReadStep, Transmit, Wait};
use crate::decode::{DecodeLevel, PhysDecodeLevel};
use crate::link::EndpointAddress;
use crate::outstation::config::*;
use crate::outstation::database::{DatabaseAccess, DatabaseHandle, DatabaseOwner, SilentDatabase};
use crate::outstation::traits::OutstationApplication;
use crate::outstation::OutstationHandle;
use crate::phys::{PhysAddr, PhysLayer, WriteProgress};
use crate::transport::real::reader::ReceiveConfig;
use crate::util::channel::RequestReceiver;
use crate::util::clock::{MonotonicClock, MonotonicTime, Now, TokioClock};
use crate::util::end::EndReason;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// Thin Tokio driver wiring [`OutstationCore`] to a [`PhysLayer`] and [`DatabaseHandle`].
pub(crate) struct OutstationTask<A: OutstationApplication> {
    core: OutstationCore<A, SilentDatabase>,
    /// The configured master address, which a communication session uses unless its connection
    /// supplies another
    master_address: EndpointAddress,
    driver: Driver,
}

/// What an outstation session is made from, apart from its transport and handlers: the user's
/// configuration and database, the queue its handle sends to, and its decode level
pub(crate) struct OutstationSetup {
    pub(crate) config: OutstationConfig,
    pub(crate) database: SilentDatabase,
    /// Notified of the changes made through the outstation's database handles
    pub(crate) database_changes: Arc<Notify>,
    /// The database's limit on the headers a READ selects, read while the setup owned the
    /// database, so starting the session doesn't lock it
    pub(crate) max_read_selection: u16,
    pub(crate) messages: RequestReceiver<OutstationMessage>,
    pub(crate) decode_level: DecodeLevel,
}

impl OutstationSetup {
    /// The setup of an outstation with the database of `database`, and the handle that controls it
    pub(crate) fn new(
        config: OutstationConfig,
        mut database: DatabaseOwner,
        decode_level: DecodeLevel,
    ) -> (Self, OutstationHandle) {
        let max_read_selection = database.with_database(|db| db.max_read_selection());
        let handle = DatabaseHandle::from_owner(database);
        let (database, database_changes) = handle.clone().split();
        let (handle, messages) = OutstationHandle::create(handle);
        let setup = Self {
            config,
            database,
            database_changes,
            max_read_selection,
            messages,
            decode_level,
        };
        (setup, handle)
    }
}

impl<A: OutstationApplication> OutstationTask<A> {
    /// The session of `setup`, over a transport read as `receive` says, whose remote is `remote`,
    /// such as the remote of a UDP socket, or [`PhysAddr::NONE`] on a connection with one peer
    pub(crate) fn with_transport(
        initial_state: Enabled,
        receive: ReceiveConfig,
        remote: PhysAddr,
        setup: OutstationSetup,
        application: A,
    ) -> Self {
        let OutstationSetup {
            config,
            database,
            database_changes,
            max_read_selection,
            messages,
            decode_level,
        } = setup;
        let clock = TokioClock::new();
        let mut core = OutstationCore::new(
            &config,
            receive,
            remote,
            database,
            max_read_selection,
            application,
            clock.now(),
        );
        core.set_decode_level(decode_level.into());
        Self {
            core,
            master_address: config.master_address,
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

    /// The outstation's own link address
    pub(crate) fn outstation_address(&self) -> EndpointAddress {
        self.core.outstation_address()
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
    /// Cancel-safe: per-connection state is re-armed by `DropGuard` on teardown, so
    /// dropping this future tears down exactly as returning from it does.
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
        let master = master.unwrap_or(self.master_address);
        self.core.begin_session(master);
        let mut task = std::mem::DropGuard::new(self, Self::reset);
        let mut cancel = pin!(cancel);
        // how much of the bytes being written this connection has taken
        let mut progress = WriteProgress::default();
        // unlike the master's, every step writes or waits, and both see a shutdown
        loop {
            let OutstationTask { core, driver, .. } = &mut *task;
            if let ControlFlow::Break(val) =
                driver.step(io, core, &mut progress, &mut cancel).await?
            {
                return Ok(val);
            }
        }
    }

    /// Process received outstation messages while idle without a session.
    pub(crate) async fn process_next_message(&mut self) -> Result<(), StopReason> {
        self.driver.control.next_message().await
    }

    fn reset(&mut self) {
        // Re-arm, don't clear: unconfirmed events return to Unselected for re-delivery.
        self.core.reset();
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
/// [`OutstationCore`] so transmit and wait steps can run while borrows into the core are live.
struct Driver {
    clock: TokioClock,
    database_changes: Arc<Notify>,
    control: TaskControl,
}

impl Driver {
    /// Poll the core, write the transmission it offers or run its read arm, and hand it any input
    /// the read arm yields, unless `cancel` resolves first
    ///
    /// `progress` is how much of the bytes the connection has taken, kept from one step to the
    /// next.
    async fn step<A: OutstationApplication, R, F: Future<Output = R>>(
        &mut self,
        io: &mut PhysLayer,
        core: &mut OutstationCore<A, SilentDatabase>,
        progress: &mut WriteProgress,
        cancel: F,
    ) -> Result<ControlFlow<R>, RunError> {
        // a level changed while a transmission was written applies from the next one
        core.set_decode_level(self.control.decode_level.into());
        let clock = self.clock;
        let io_step = async {
            match core.poll(now(clock)) {
                Output::Transmit(tx) => {
                    self.transmit(io, progress, tx).await?;
                    Ok(None)
                }
                Output::Wait { read, deadline } => self.wait(io, progress, read, deadline).await,
            }
        };

        // biased, so a connection that replaces this one wins before the core is polled
        let input = tokio::select! {
            biased;
            val = cancel => return Ok(ControlFlow::Break(val)),
            res = io_step => res?,
        };

        if let Some(input) = input {
            // input the read arm yields is handled at once, outside the race, and runs to
            // completion before switching TCP connections or shutting down
            input.handle(now(clock)).await;
        }

        Ok(ControlFlow::Continue(()))
    }

    /// Write the transmission whose first bytes `tx` offers, starting where `progress` says
    async fn transmit<A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        progress: &mut WriteProgress,
        tx: Transmit<'_, A, SilentDatabase>,
    ) -> Result<(), RunError> {
        // a write can block on a peer that stops reading. Biased, so a shutdown or disable already
        // requested writes nothing. Other messages are taken while it waits, and a decode level
        // they change applies to the core from the next transmission. One race covers all the
        // frames of a transmission, which is cheaper than one per frame, and nothing else needs
        // to run between them
        let level = self.control.decode_level.physical;
        let write_result = tokio::select! {
            biased;
            stop = self.control.wait_for_stop() => return Err(stop.into()),
            res = write_frames(io, progress, level, self.clock, tx) => res,
        };

        write_result.map_err(EndReason::from)?;
        Ok(())
    }

    /// Wait for the next handle message, timer deadline, input from the read arm `read`, or
    /// database change.
    ///
    /// Database wakeups are level-triggered hints: returning `Ok(None)` lets the next
    /// `OutstationCore::poll` re-check whether unsolicited events can be sent.
    async fn wait<'a, A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        progress: &mut WriteProgress,
        read: Wait<'a, A, SilentDatabase>,
        deadline: Option<MonotonicTime>,
    ) -> Result<Option<Input<'a, A, SilentDatabase>>, RunError> {
        let level = self.control.decode_level.physical;
        // biased, so a handle message, and with it a shutdown, wins over input or a deadline. The
        // read arm is raced as a whole, so a stalled link-layer reply doesn't hold them up
        tokio::select! {
            biased;
            res = self.control.next_message() => {
                res?;
                Ok(None)
            }
            _ = self.clock.sleep_until(deadline) => Ok(None),
            res = read_arm(io, progress, level, read) => Ok(Some(res?)),
            _ = self.database_changes.notified() => Ok(None),
        }
    }
}

/// Write the link-layer replies and read the bytes the read arm `read` asks for, until it yields
/// input for the core
///
/// Dropping it at any point loses nothing: a reply keeps its place in the core and `progress`
/// how much of it the stream took, ready input stays in the core, and the bytes read so far stay
/// buffered there.
pub(super) async fn read_arm<'a, A: OutstationApplication, D: DatabaseAccess>(
    io: &mut PhysLayer,
    progress: &mut WriteProgress,
    level: PhysDecodeLevel,
    mut read: Wait<'a, A, D>,
) -> Result<Input<'a, A, D>, EndReason> {
    loop {
        read = match read.step() {
            ReadStep::Reply(reply) => {
                let chunk = reply.chunk();
                io.write_frame(chunk.bytes, chunk.destination, progress, level)
                    .await?;
                reply.written()
            }
            ReadStep::Read(mut space) => {
                let (count, source) = io.read(space.space(), level).await?;
                space.received(count, source)
            }
            ReadStep::Input(input) => return Ok(input),
            ReadStep::Close(fault) => return Err(fault.into()),
        };
    }
}

/// Write the bytes `tx` offers and those the core offers after them, telling the core each time
/// they're written, until the last bytes of the transmission are
///
/// `progress` records how much of the bytes being written the stream took, so a dropped call
/// followed by another resumes them where it stopped.
async fn write_frames<A: OutstationApplication>(
    io: &mut PhysLayer,
    progress: &mut WriteProgress,
    level: PhysDecodeLevel,
    clock: TokioClock,
    mut tx: Transmit<'_, A, SilentDatabase>,
) -> Result<(), std::io::Error> {
    loop {
        let chunk = tx.bytes();
        io.write_frame(chunk.bytes, chunk.destination, progress, level)
            .await?;
        // nothing runs between the write and the next poll, so they share one reading
        let now = now(clock);
        let Some(core) = tx.written(now) else {
            return Ok(());
        };
        let Output::Transmit(next) = core.poll(now) else {
            return Ok(());
        };
        tx = next;
    }
}

/// The time to pass the core: the outstation never reads the wall time
fn now(clock: TokioClock) -> Now {
    Now {
        monotonic: clock.now(),
        wall: None,
    }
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
        match self.messages.receive().await? {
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
