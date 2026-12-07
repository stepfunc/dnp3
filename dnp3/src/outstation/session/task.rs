// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::mem::DropGuard;
use std::ops::ControlFlow;
use std::pin::pin;
use std::sync::Arc;

use dnp3_core::outstation::database::{Database, PreparedDatabase};
use dnp3_core::outstation::{Outstation, OutstationTransport};
use tokio::sync::Notify;
use tokio::task::coop::consume_budget;

use super::driver::Driver;
use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::outstation::database::{DatabaseHandle, SilentDatabase};
use crate::outstation::messages::OutstationMessage;
use crate::outstation::{OutstationApplication, OutstationConfig, OutstationHandle};
use crate::phys::PhysLayer;
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// The core the driver runs, over the database its handles share
pub(super) type Core<A> = Outstation<A, SilentDatabase>;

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
            driver: Driver::new(
                clock,
                database_changes,
                messages,
                initial_state,
                decode_level,
            ),
        }
    }

    pub(crate) fn enabled(&self) -> Enabled {
        self.driver.enabled()
    }

    /// True once shutdown is requested, or every handle is dropped
    pub(crate) fn is_shutdown(&self) -> bool {
        self.driver.is_shutdown()
    }

    /// An observer of the shutdown signal, for waits outside the session
    pub(crate) fn shutdown_listener(&self) -> ShutdownListener {
        self.driver.shutdown_listener()
    }

    /// Close and drain the request queue once the task has stopped for good
    pub(crate) async fn finish(self) {
        self.driver.close_and_drain().await;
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
        self.driver.next_message().await
    }

    fn abandon(&mut self) {
        // Re-arm, don't clear: unconfirmed events return to Unselected for re-delivery.
        self.core.abandon();
    }
}
