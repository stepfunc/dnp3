// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::{pending, ready, Future};

use crate::app::Shutdown;
use crate::link::EndpointAddress;
use crate::master::session::task::MasterRunner;
use crate::master::MasterApplication;
use crate::outstation::session::task::OutstationRunner;
use crate::outstation::OutstationApplication;
use crate::phys::PhysLayer;
use crate::util::lifecycle::RunError;
use crate::util::run_state::RunObserver;

/// What a connection supplies for the session it opens, apart from the physical layer
#[derive(Default, Copy, Clone, Debug)]
pub(crate) struct SessionSettings {
    /// The outstation's master address for this session instead of the configured one
    pub(crate) master_address: Option<EndpointAddress>,
}

/// What the shared connection code needs from a master or outstation session
pub(crate) trait RoleSession {
    /// The channel's run state
    fn run_state(&mut self) -> &mut RunObserver;

    /// The channel's run state, and the work of a role that has no session, for the waits between
    /// sessions, which race the two: processing the messages of the role's handles. A request is
    /// refused, and anything else applies. It completes only if the handles are gone, which shuts
    /// the channel down, and dropping it loses no message
    fn offline(&mut self) -> (&mut RunObserver, impl Future<Output = Shutdown>);

    /// Run a session on the physical layer `io` that a connection opened with `settings`, and close
    /// it when the session stops, before anything the session left unfinished fails
    fn run(&mut self, io: PhysLayer, settings: SessionSettings) -> impl Future<Output = RunError>;

    /// End the session for good once it has stopped: requests still queued fail with `Shutdown`
    fn finish(self) -> impl Future<Output = ()>;
}

impl<A: MasterApplication> RoleSession for MasterRunner<A> {
    fn run_state(&mut self) -> &mut RunObserver {
        self.run_state()
    }

    fn offline(&mut self) -> (&mut RunObserver, impl Future<Output = Shutdown>) {
        self.offline()
    }

    fn run(&mut self, io: PhysLayer, settings: SessionSettings) -> impl Future<Output = RunError> {
        if settings.master_address.is_some() {
            tracing::warn!("Attempted to change master address on a master session. This feature is only supported for outstation clients.");
        }
        self.run(io, None)
    }

    fn finish(self) -> impl Future<Output = ()> {
        self.finish()
    }
}

impl<A: OutstationApplication> RoleSession for OutstationRunner<A> {
    fn run_state(&mut self) -> &mut RunObserver {
        self.run_state()
    }

    // an outstation's handles send its task nothing
    fn offline(&mut self) -> (&mut RunObserver, impl Future<Output = Shutdown>) {
        (self.run_state(), pending())
    }

    fn run(
        &mut self,
        mut io: PhysLayer,
        settings: SessionSettings,
    ) -> impl Future<Output = RunError> {
        async move { self.run(&mut io, settings.master_address).await }
    }

    fn finish(self) -> impl Future<Output = ()> {
        ready(())
    }
}
