// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Connection lifecycle orchestration for concrete sessions.

use std::convert::Infallible;
use std::future::Future;
use std::time::Duration;

use super::{wait_for_enabled, wait_for_retry, RoleSession, SessionSettings};
use crate::phys::PhysLayer;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use dnp3_core::driver::EndReason;

/// The connection-specific parts of a channel that opens a physical layer, runs a session on it,
/// and retries when either fails
///
/// Each method reports its event to the channel's listener, if it has one.
pub(crate) trait Connection {
    /// The master or outstation session the channel runs
    type Role: RoleSession;

    /// What the channel remembers about an open physical layer until it closes
    type Peer;

    /// Keep the physical layer open until the wait after a failed session ends
    const CLOSE_AFTER_RETRY_WAIT: bool = true;

    fn session(&mut self) -> &mut Self::Role;

    /// The session is disabled
    fn disabled(&mut self) -> impl Future<Output = ()>;

    /// Open the physical layer, with the settings of the session it runs, or fail with the delay
    /// before trying again or with shutdown
    fn open(
        &mut self,
    ) -> impl Future<Output = Result<(PhysLayer, Self::Peer, SessionSettings), OpenError>>;

    /// The session failed, returning the delay before opening again, which can be zero
    fn failed(&mut self, peer: Self::Peer, err: EndReason) -> impl Future<Output = Duration>;
}

/// Why [`Connection::open`] didn't open the physical layer
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum OpenError {
    /// try again after this delay
    Retry(Duration),
    /// shutdown was requested while opening
    Shutdown,
}

/// Run a channel until it's shut down: wait while it's disabled, open the physical layer, run the
/// session on it, and wait before retrying when either fails
pub(crate) async fn run_connection<C: Connection>(connection: &mut C) {
    while let Err(StopReason::Disable) = run_enabled(connection).await {}
}

/// Wait until the session is enabled, then run it until it's disabled or shut down
async fn run_enabled<C: Connection>(connection: &mut C) -> Result<Infallible, StopReason> {
    if connection.session().enabled() == Enabled::No {
        // a shutdown already requested ends the task without reporting `Disabled` first, and
        // without waiting on that callback to drain the queue
        if connection.session().is_shutdown() {
            return Err(StopReason::Shutdown);
        }
        connection.disabled().await;
        wait_for_enabled(connection.session()).await?;
    }
    loop {
        // opening can fail without waiting, and a serial port opens synchronously
        if connection.session().is_shutdown() {
            return Err(StopReason::Shutdown);
        }
        let (mut phys, peer, settings) = match connection.open().await {
            Ok(x) => x,
            Err(OpenError::Shutdown) => return Err(StopReason::Shutdown),
            Err(OpenError::Retry(delay)) => {
                wait_for_retry(connection.session(), delay).await?;
                continue;
            }
        };
        let err = match connection.session().run(&mut phys, settings).await {
            RunError::Stop(reason) => return Err(reason),
            RunError::Link(fault) => EndReason::Link(fault),
            RunError::Io(fault) => EndReason::Io(fault),
        };
        let delay = connection.failed(peer, err).await;
        // dropped here, or after the wait
        let _phys = C::CLOSE_AFTER_RETRY_WAIT.then_some(phys);
        if !delay.is_zero() {
            wait_for_retry(connection.session(), delay).await?;
        }
    }
}
