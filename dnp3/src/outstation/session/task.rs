// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::{pending, ready, Future};

use dnp3_core::outstation::{Outstation, OutstationSetup, OutstationTransport};

use super::driver::Driver;
use crate::app::Shutdown;
use crate::link::EndpointAddress;
use crate::outstation::database::SharedDatabase;
use crate::outstation::handle::ChannelObserver;
use crate::outstation::{
    OutstationApplication, OutstationChannel, OutstationChannelConfig, OutstationConfig,
    OutstationError,
};
use crate::phys::{PhysLayer, PhysSettings};
use crate::session::RoleSession;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::RunError;
use crate::util::run_state::RunObserver;

/// The core the driver runs, over the database its handles share
pub(super) type Core<A> = Outstation<A, SharedDatabase>;

/// A session of the core the driver runs
pub(super) type Session<'a, A> = dnp3_core::outstation::Session<'a, A, SharedDatabase>;

/// Thin Tokio driver wiring [`Outstation`] to a [`PhysLayer`] and the databases of its outstations
pub(crate) struct OutstationRunner<A: OutstationApplication> {
    core: Core<A>,
    driver: Driver,
    /// the master address a connection's handler supplied last, instead of the configured one
    master: Option<EndpointAddress>,
}

/// What an outstation channel's task is built from: its settings, its outstations, and
/// what it observes of its handles
pub(crate) struct ChannelSetup<A: OutstationApplication> {
    /// read only when the task is built, so the builder can change it until then, except for the
    /// decode level, which is the channel's once it exists
    pub(in crate::outstation) config: OutstationChannelConfig,
    outstations: OutstationSetup<A, SharedDatabase>,
    observer: ChannelObserver,
}

impl<A: OutstationApplication> ChannelSetup<A> {
    /// The setup of a channel with `config`'s settings and no outstations yet, and the handle that
    /// controls it
    pub(crate) fn new(config: OutstationChannelConfig) -> (Self, OutstationChannel) {
        let (channel, observer) = OutstationChannel::create(config.decode_level);
        let setup = Self {
            config,
            outstations: OutstationSetup::new(),
            observer,
        };
        (setup, channel)
    }

    /// The channel's settings
    pub(crate) fn config(&self) -> &OutstationChannelConfig {
        &self.config
    }

    /// Add the outstation `config` describes, over `database`
    ///
    /// Fails if the channel already has an outstation with the same address.
    pub(crate) fn add_outstation(
        &mut self,
        config: OutstationConfig,
        database: SharedDatabase,
        application: A,
    ) -> Result<(), OutstationError> {
        self.outstations
            .add_outstation(config, database, application)
    }

    /// The task that runs the channel, reaching its master over `transport`
    pub(crate) fn into_runner(self, transport: OutstationTransport) -> OutstationRunner<A> {
        let clock = TokioClock::new();
        let core = Outstation::new(
            &self.config.channel,
            self.outstations,
            transport,
            clock.now(),
        );
        let phys = PhysSettings {
            level: self.config.decode_level.physical,
            write_timeout: self.config.write_timeout,
        };
        let driver = Driver::new(clock, self.observer, phys);
        OutstationRunner {
            core,
            driver,
            master: None,
        }
    }
}

impl<A: OutstationApplication> OutstationRunner<A> {
    /// Run a communication session until either a `RunError` occurs or the future `cancel` returns
    /// resolves while no input is being handled.
    ///
    /// Writes and idle waits stay cancellable by `cancel`, a disable and a shutdown, while input
    /// that is being handled always finishes before the session switches connections or stops.
    /// `cancel` is called when the session starts.
    ///
    /// Cancel-safe: dropping this future drops the session, which ends it exactly as returning
    /// from it does.
    pub(crate) async fn run_until<R, C: Future<Output = R>, F: FnOnce() -> C>(
        &mut self,
        io: &mut PhysLayer,
        cancel: F,
    ) -> Result<R, RunError> {
        let OutstationRunner {
            core,
            driver,
            master,
        } = self;
        // the session ends however the run does, when it drops: an error, the cancellation, or the
        // run dropped
        let session = core.begin_session(*master);
        driver.run(io, session, cancel).await
    }
}

impl<A: OutstationApplication> RoleSession for OutstationRunner<A> {
    fn run_state(&mut self) -> &mut RunObserver {
        self.driver.run_state()
    }

    // an outstation's handles send its task nothing
    fn offline(&mut self) -> (&mut RunObserver, impl Future<Output = Shutdown>) {
        (self.run_state(), pending())
    }

    fn set_master_address(&mut self, address: EndpointAddress) {
        self.master = Some(address);
    }

    fn run(&mut self, mut io: PhysLayer) -> impl Future<Output = RunError> {
        async move {
            let Err(err) = self.run_until(&mut io, pending::<!>).await;
            err
        }
    }

    fn finish(self) -> impl Future<Output = ()> {
        ready(())
    }
}

#[cfg(test)]
mod test_access {
    use super::*;
    use crate::decode::PhysDecodeLevel;

    impl<A: OutstationApplication> OutstationRunner<A> {
        /// The level physical I/O logs at
        pub(crate) fn phys_level(&self) -> PhysDecodeLevel {
            self.driver.phys_level()
        }
    }
}
