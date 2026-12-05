// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::time::Duration;

use crate::app::{ExponentialBackOff, RetryStrategy};
use crate::phys::PhysLayer;
use crate::session::connection::{run_connection, Connection, OpenError};
use crate::session::{RoleSession, Session, SessionSettings};
use crate::udp::factory::UdpFactory;
use crate::util::end::EndReason;
use crate::util::shutdown::ShutdownListener;

pub(crate) struct UdpTask<S: RoleSession> {
    session: Session<S>,
    socket: UdpLink,
}

/// The socket factory and its retry state, which don't depend on the session, so they're compiled
/// once
struct UdpLink {
    factory: UdpFactory,
    back_off: ExponentialBackOff,
}

impl<S: RoleSession> UdpTask<S> {
    pub(crate) fn new(session: Session<S>, factory: UdpFactory, retry: RetryStrategy) -> Self {
        Self {
            session,
            socket: UdpLink {
                factory,
                back_off: ExponentialBackOff::new(retry),
            },
        }
    }

    #[expect(
        clippy::manual_async_fn,
        reason = "an async fn's future holds `self` twice, as its argument and as a local"
    )]
    pub(crate) fn run(mut self) -> impl Future<Output = ()> {
        async move {
            run_connection(&mut self).await;
            self.session.finish().await;
        }
    }
}

impl UdpLink {
    async fn open(&mut self, mut shutdown: ShutdownListener) -> Result<PhysLayer, OpenError> {
        // biased, so a shutdown wins over an open that is ready
        let result = tokio::select! {
            biased;
            _ = shutdown.wait() => return Err(OpenError::Shutdown),
            result = self.factory.open() => result,
        };
        match result {
            Ok(phys) => {
                self.back_off.on_success();
                Ok(phys)
            }
            Err(err) => {
                tracing::error!("{err}");
                Err(OpenError::Retry(self.back_off.on_failure()))
            }
        }
    }
}

impl<S: RoleSession> Connection for UdpTask<S> {
    type Role = S;
    type Peer = ();

    const CLOSE_AFTER_RETRY_WAIT: bool = false;

    fn session(&mut self) -> &mut Session<S> {
        &mut self.session
    }

    async fn disabled(&mut self) {}

    async fn open(&mut self) -> Result<(PhysLayer, (), SessionSettings), OpenError> {
        let shutdown = self.session.shutdown_listener();
        Ok((
            self.socket.open(shutdown).await?,
            (),
            SessionSettings::default(),
        ))
    }

    async fn failed(&mut self, _: (), err: EndReason) -> Duration {
        tracing::warn!("{err}");
        self.socket.back_off.on_failure()
    }
}
