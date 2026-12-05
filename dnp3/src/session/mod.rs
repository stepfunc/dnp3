// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Concrete role composition shared by connection runners.

pub(crate) mod connection;
pub(crate) mod io;

use std::future::Future;

use crate::app::Shutdown;
use crate::link::constant::LINK_HEADER_LENGTH;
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

/// A master or outstation session, with the waits every connection shares
///
/// Allows for the sharing of connection code (e.g. TCP/TLS client + serial)
/// between masters and outstations
pub(crate) struct Session<S: RoleSession> {
    inner: S,
}

impl<S: RoleSession> Session<S> {
    pub(crate) fn new(inner: S) -> Self {
        Self { inner }
    }

    /// True once shutdown is requested, or every handle is dropped
    pub(crate) fn is_shutdown(&self) -> bool {
        self.inner.is_shutdown()
    }

    /// An observer of the shutdown signal, for waits that don't poll the session
    pub(crate) fn shutdown_listener(&self) -> ShutdownListener {
        self.inner.shutdown_listener()
    }

    /// End the session for good once it has stopped: requests still queued fail with `Shutdown`
    pub(crate) fn finish(self) -> impl Future<Output = ()> {
        self.inner.finish()
    }

    pub(crate) fn enabled(&self) -> Enabled {
        self.inner.enabled()
    }

    pub(crate) async fn process_next_message(&mut self) -> Result<(), StopReason> {
        self.inner.process_next_message().await
    }

    /// Run a session on the physical layer `io` that a connection opened with `settings`
    pub(crate) fn run<'a>(
        &'a mut self,
        io: &'a mut PhysLayer,
        settings: SessionSettings,
    ) -> impl Future<Output = RunError> + 'a {
        self.inner.run(io, settings)
    }

    pub(crate) async fn wait_for_enabled(&mut self) -> Result<(), Shutdown> {
        loop {
            if self.enabled() == Enabled::Yes {
                return Ok(());
            }

            if let Err(StopReason::Shutdown) = self.process_next_message().await {
                return Err(Shutdown);
            }
        }
    }

    pub(crate) async fn wait_for_retry(&mut self, duration: Duration) -> Result<(), StopReason> {
        let deadline = deadline(tokio::time::Instant::now(), duration);

        loop {
            tokio::select! {
                result = self.process_next_message() => {
                   result?;
                   if self.enabled() == Enabled::No {
                       return Err(StopReason::Disable)
                   }
                }
                _ = tokio::time::sleep_until(deadline) => {
                   return Ok(());
                }
            }
        }
    }
}

impl<A: MasterApplication> Session<MasterTask<A>> {
    /// Run a master session on the physical layer `io` of a connection identified by the link
    /// `header` it received first, if any, which the session processes first
    pub(crate) fn run_with_header<'a>(
        &'a mut self,
        io: &'a mut PhysLayer,
        header: Option<[u8; LINK_HEADER_LENGTH]>,
    ) -> impl Future<Output = RunError> + 'a {
        self.inner.run(io, header)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::LinkConfig;
    use crate::master::test_fixtures::NullHandler;
    use crate::master::{MasterChannel, MasterChannelConfig, MasterConfig};
    use crate::transport::real::reader::ReceiveConfig;
    use crate::util::channel::DEFAULT_QUEUE_SIZE;

    #[tokio::test]
    async fn retry_wait_accepts_a_delay_too_long_to_represent() {
        let (channel, rx) = MasterChannel::<NullHandler>::create(DEFAULT_QUEUE_SIZE);
        let mut session = Session::new(MasterTask::new(
            Enabled::Yes,
            ReceiveConfig::stream(LinkConfig::test()),
            MasterChannelConfig::new(MasterConfig::new(EndpointAddress::raw(1))),
            rx,
        ));

        let (result, _) = tokio::join!(session.wait_for_retry(Duration::MAX), channel.disable());
        assert!(matches!(result, Err(StopReason::Disable)));
    }
}
