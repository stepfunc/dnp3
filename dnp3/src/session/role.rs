// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;

use crate::link::EndpointAddress;
use crate::master::session::task::MasterTask;
use crate::master::MasterApplication;
use crate::outstation::session::task::OutstationTask;
use crate::outstation::OutstationApplication;
use crate::phys::PhysLayer;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// What a connection supplies for the session it opens, apart from the physical layer
#[derive(Default, Copy, Clone, Debug)]
pub(crate) struct SessionSettings {
    /// The outstation's master address for this session instead of the configured one
    pub(crate) master_address: Option<EndpointAddress>,
}

/// What the shared connection code needs from a master or outstation session
pub(crate) trait RoleSession {
    fn enabled(&self) -> Enabled;

    /// True once shutdown is requested, or every handle is dropped
    fn is_shutdown(&self) -> bool;

    /// An observer of the shutdown signal, for waits that don't poll the session
    fn shutdown_listener(&self) -> ShutdownListener;

    fn process_next_message(&mut self) -> impl Future<Output = Result<(), StopReason>>;

    /// Run a session on the physical layer `io` that a connection opened with `settings`
    fn run(
        &mut self,
        io: &mut PhysLayer,
        settings: SessionSettings,
    ) -> impl Future<Output = RunError>;

    /// End the session for good once it has stopped: requests still queued fail with `Shutdown`
    fn finish(self) -> impl Future<Output = ()>;
}

impl<A: MasterApplication> RoleSession for MasterTask<A> {
    fn enabled(&self) -> Enabled {
        self.enabled()
    }

    fn is_shutdown(&self) -> bool {
        self.is_shutdown()
    }

    fn shutdown_listener(&self) -> ShutdownListener {
        self.shutdown_listener()
    }

    fn process_next_message(&mut self) -> impl Future<Output = Result<(), StopReason>> {
        self.process_next_message()
    }

    fn run(
        &mut self,
        io: &mut PhysLayer,
        settings: SessionSettings,
    ) -> impl Future<Output = RunError> {
        if settings.master_address.is_some() {
            tracing::warn!("Attempted to change master address on a master session. This feature is only supported for outstation clients.");
        }
        self.run(io, None)
    }

    fn finish(self) -> impl Future<Output = ()> {
        self.finish()
    }
}

impl<A: OutstationApplication> RoleSession for OutstationTask<A> {
    fn enabled(&self) -> Enabled {
        self.enabled()
    }

    fn is_shutdown(&self) -> bool {
        self.is_shutdown()
    }

    fn shutdown_listener(&self) -> ShutdownListener {
        self.shutdown_listener()
    }

    fn process_next_message(&mut self) -> impl Future<Output = Result<(), StopReason>> {
        self.process_next_message()
    }

    fn run(
        &mut self,
        io: &mut PhysLayer,
        settings: SessionSettings,
    ) -> impl Future<Output = RunError> {
        self.run(io, settings.master_address)
    }

    fn finish(self) -> impl Future<Output = ()> {
        self.finish()
    }
}
