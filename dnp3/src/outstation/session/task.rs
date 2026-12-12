// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::sync::Arc;

use dnp3_core::outstation::database::Database;
use dnp3_core::outstation::{Outstation, OutstationSetup, OutstationTransport};
use tokio::sync::Notify;

use super::driver::Driver;
use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::outstation::database::{DatabaseHandle, SilentDatabase};
use crate::outstation::{
    OutstationApplication, OutstationChannel, OutstationChannelConfig, OutstationConfig,
    OutstationError,
};
use crate::phys::{PhysLayer, PhysSettings};
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::RunError;

/// The core the driver runs, over the database its handles share
pub(super) type Core<A> = Outstation<A, SilentDatabase>;

/// A session of the core the driver runs
pub(super) type Session<'a, A> = dnp3_core::outstation::Session<'a, A, SilentDatabase>;

/// Thin Tokio driver wiring [`Outstation`] to a [`PhysLayer`] and the databases of its outstations
pub(crate) struct OutstationTask<A: OutstationApplication> {
    core: Core<A>,
    driver: Driver,
}

/// What an outstation channel's task is built from: its settings, its outstations, the
/// notification that every database of the channel shares, and the queue its handles send to
pub(crate) struct ChannelSetup<A: OutstationApplication> {
    config: OutstationChannelConfig,
    outstations: OutstationSetup<A, SilentDatabase>,
    /// notified of the changes made through the handles of every database of the channel
    database_changes: Arc<Notify>,
    messages: RequestReceiver<DecodeLevel>,
}

impl<A: OutstationApplication> ChannelSetup<A> {
    /// The setup of a channel with `config`'s settings and no outstations yet, and the handle that
    /// controls it
    pub(crate) fn new(config: OutstationChannelConfig) -> (Self, OutstationChannel) {
        let (channel, messages) = OutstationChannel::create();
        let setup = Self {
            config,
            outstations: OutstationSetup::new(),
            database_changes: Arc::new(Notify::new()),
            messages,
        };
        (setup, channel)
    }

    /// The channel's settings
    pub(crate) fn config(&self) -> &OutstationChannelConfig {
        &self.config
    }

    /// The channel's settings, to change before the task is built, which is when they're read
    #[cfg_attr(
        not(feature = "ffi"),
        expect(
            dead_code,
            reason = "only the FFI bridge changes the settings after the setup is made"
        )
    )]
    pub(crate) fn config_mut(&mut self) -> &mut OutstationChannelConfig {
        &mut self.config
    }

    /// Add the outstation `config` describes, over `database`, with the application that
    /// `application` builds from the handle to that database, and return the handle
    ///
    /// Fails if the channel already has an outstation with the same address.
    pub(crate) fn add_outstation<F: FnOnce(&DatabaseHandle) -> A>(
        &mut self,
        config: OutstationConfig,
        database: Database,
        application: F,
    ) -> Result<DatabaseHandle, OutstationError> {
        let handle = DatabaseHandle::with_notify(database, self.database_changes.clone());
        let application = application(&handle);
        self.outstations
            .add_outstation(config, handle.silent(), application)?;
        Ok(handle)
    }

    /// The task that runs the channel, reaching its master over `transport`
    pub(crate) fn into_task(self, transport: OutstationTransport) -> OutstationTask<A> {
        let clock = TokioClock::new();
        let mut core = Outstation::new(
            &self.config.channel,
            self.outstations,
            transport,
            clock.now(),
        );
        core.manage()
            .set_decode_level(self.config.decode_level.core());
        let phys = PhysSettings {
            level: self.config.decode_level.physical,
            write_timeout: self.config.write_timeout,
        };
        let driver = Driver::new(clock, self.database_changes, self.messages, phys);
        OutstationTask { core, driver }
    }
}

impl<A: OutstationApplication> OutstationTask<A> {
    /// The channel's run state and the decode levels the handles set, for the waits between
    /// sessions
    pub(crate) fn messages(&mut self) -> &mut RequestReceiver<DecodeLevel> {
        self.driver.messages()
    }

    /// Apply a decode level received while there is no session
    pub(crate) fn process_offline(&mut self, level: DecodeLevel) {
        self.driver.set_decode_level(level, self.core.manage());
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
    /// Writes and idle waits stay cancellable by `cancel`, a disable and a shutdown, while input
    /// that is being handled always finishes before the session switches connections or stops.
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
}
