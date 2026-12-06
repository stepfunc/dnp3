// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Concrete role composition shared by connection runners.

use crate::app::Shutdown;

pub(crate) mod connection;
pub(crate) mod io;

use std::future::Future;

use crate::link::EndpointAddress;
use crate::master::session::task::MasterTask;
use crate::master::MasterApplication;
use crate::outstation::session::task::OutstationTask;
use crate::outstation::OutstationApplication;
use crate::phys::PhysLayer;
use crate::util::deadline::deadline;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;
use std::time::Duration;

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

/// Wait until `session` is enabled, or fail if it's shut down meanwhile
pub(crate) async fn wait_for_enabled<S: RoleSession>(session: &mut S) -> Result<(), Shutdown> {
    loop {
        if session.enabled() == Enabled::Yes {
            return Ok(());
        }

        if let Err(StopReason::Shutdown) = session.process_next_message().await {
            return Err(Shutdown::default());
        }
    }
}

/// Wait `duration` before `session` tries again, unless it's disabled or shut down meanwhile
pub(crate) async fn wait_for_retry<S: RoleSession>(
    session: &mut S,
    duration: Duration,
) -> Result<(), StopReason> {
    let deadline = deadline(tokio::time::Instant::now(), duration);

    loop {
        tokio::select! {
            result = session.process_next_message() => {
               result?;
               if session.enabled() == Enabled::No {
                   return Err(StopReason::Disable)
               }
            }
            _ = tokio::time::sleep_until(deadline) => {
               return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::LinkErrorMode;

    use crate::master::{MasterChannel, MasterChannelConfig, MasterConfig};
    use crate::util::channel::DEFAULT_QUEUE_SIZE;
    use crate::util::test_support::NullHandler;
    use dnp3_core::driver::ReceiveConfig;

    #[tokio::test]
    async fn retry_wait_accepts_a_delay_too_long_to_represent() {
        let (channel, rx) = MasterChannel::<NullHandler>::create(DEFAULT_QUEUE_SIZE);
        let mut session = MasterTask::new(
            Enabled::Yes,
            ReceiveConfig::stream(LinkErrorMode::Close),
            MasterChannelConfig::new(MasterConfig::new(EndpointAddress::try_new(1).unwrap())),
            rx,
        );

        let (result, _) = tokio::join!(
            wait_for_retry(&mut session, Duration::MAX),
            channel.disable()
        );
        assert!(matches!(result, Err(StopReason::Disable)));
    }
}
