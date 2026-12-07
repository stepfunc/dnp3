// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::sync::Arc;

use dnp3_core::outstation::database::{Database, PreparedDatabase};
use dnp3_core::outstation::{Outstation, OutstationTransport};
use tokio::sync::Notify;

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

/// A session of the core the driver runs
pub(super) type Session<'a, A> = dnp3_core::outstation::Session<'a, A, SilentDatabase>;

/// Thin Tokio driver wiring [`Outstation`] to a [`PhysLayer`] and [`DatabaseHandle`].
pub(crate) struct OutstationTask<A: OutstationApplication> {
    core: Core<A>,
    driver: Driver,
}

/// What an outstation session is made from, apart from its transport and handlers: the user's
/// configuration and database, the queue its handle sends to, and its decode level
pub(crate) struct OutstationSetup {
    config: OutstationConfig,
    /// The database the handles share, prepared while the setup owned it, so starting the session
    /// doesn't lock it
    database: PreparedDatabase<SilentDatabase>,
    /// Notified of the changes made through the outstation's database handles
    database_changes: Arc<Notify>,
    messages: RequestReceiver<OutstationMessage>,
    decode_level: DecodeLevel,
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

    /// The outstation's configuration
    pub(crate) fn config(&self) -> &OutstationConfig {
        &self.config
    }

    /// The task that runs the outstation with `application`, reaching its master over `transport`,
    /// with communication `enabled` or not
    pub(crate) fn into_task<A: OutstationApplication>(
        self,
        enabled: Enabled,
        transport: OutstationTransport,
        application: A,
    ) -> OutstationTask<A> {
        let clock = TokioClock::new();
        let core = Outstation::new(
            &self.config,
            transport,
            self.database,
            application,
            clock.now(),
        );
        let driver = Driver::new(
            clock,
            self.database_changes,
            self.messages,
            enabled,
            self.decode_level,
        );
        OutstationTask { core, driver }
    }
}

impl<A: OutstationApplication> OutstationTask<A> {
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
    /// Cancel-safe: dropping this future drops the session, which ends it exactly as returning
    /// from it does.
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
        let OutstationTask { core, driver } = self;
        // the session ends however the run does, when it drops: an error, the cancellation, or the
        // run dropped
        let session = core.begin_session(master);
        driver.run(io, session, cancel).await
    }

    /// Process received outstation messages while idle without a session.
    pub(crate) async fn process_next_message(&mut self) -> Result<(), StopReason> {
        self.driver.next_message().await
    }
}
