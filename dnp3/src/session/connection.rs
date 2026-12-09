// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Connection lifecycle orchestration for concrete sessions.

use std::future::Future;
use std::time::Duration;

use super::{wait_for_enabled, wait_for_retry, RoleSession, SessionSettings};
use crate::app::Shutdown;
use crate::phys::PhysLayer;
use crate::util::lifecycle::{RunError, StopReason};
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
    /// before trying again, or with the disable or shutdown that stopped it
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
    /// a disable or a shutdown was requested while opening
    Stop(StopReason),
}

/// Run a channel until it's shut down: wait while it's disabled, open the physical layer, run the
/// session on it, and wait before retrying when either fails
///
/// `Disabled` is reported when the task starts, since every channel starts disabled, and once for
/// every disable that stops the channel, after the physical layer is dropped, even when an enable
/// has followed it already. Then the wait to be enabled allows the next run.
pub(crate) async fn run_connection<C: Connection>(connection: &mut C) {
    // a shutdown already requested ends the task without reporting `Disabled` first, and without
    // waiting on that callback to drain the queue
    if connection.session().messages().run.stop() == Some(StopReason::Shutdown) {
        return;
    }
    loop {
        connection.disabled().await;
        if admitted(connection).await.is_err() {
            return;
        }
        tracing::info!("communication enabled");
        let Err(reason) = run_enabled(connection).await;
        if reason == StopReason::Shutdown {
            return;
        }
        tracing::info!("communication disabled");
    }
}

/// Wait until the channel is enabled, and still is when the task looks again before it attempts
/// anything. A disable that lands in between stopped nothing, so it is waited out here: reported,
/// it would be a second `Disabled` with nothing since the first
async fn admitted<C: Connection>(connection: &mut C) -> Result<(), Shutdown> {
    loop {
        wait_for_enabled(connection.session()).await?;
        // a shutdown found here is final, so the next wait fails with it
        if connection.session().messages().run.stop().is_none() {
            return Ok(());
        }
    }
}

/// Run the session of a channel just allowed to run until a disable or a shutdown stops it
async fn run_enabled<C: Connection>(connection: &mut C) -> Result<!, StopReason> {
    loop {
        match connection.open().await {
            Err(OpenError::Stop(reason)) => return Err(reason),
            Err(OpenError::Retry(delay)) => wait_for_retry(connection.session(), delay).await?,
            Ok((mut phys, peer, settings)) => {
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
        // before opening again: a failed session can be followed by no wait, and a serial port
        // opens synchronously
        if let Some(reason) = connection.session().messages().run.stop() {
            return Err(reason);
        }
    }
}
