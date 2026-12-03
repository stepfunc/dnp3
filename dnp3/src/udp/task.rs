// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::time::Duration;

use crate::app::{ExponentialBackOff, RetryStrategy};
use crate::link::error::LinkError;
use crate::phys::PhysLayer;
use crate::session::connection::{run_connection, Connection, OpenError};
use crate::session::Session;
use crate::udp::factory::UdpFactory;

pub(crate) struct UdpTask {
    session: Session,
    factory: UdpFactory,
    back_off: ExponentialBackOff,
}

impl UdpTask {
    pub(crate) fn new(session: Session, factory: UdpFactory, retry: RetryStrategy) -> Self {
        Self {
            session,
            factory,
            back_off: ExponentialBackOff::new(retry),
        }
    }

    pub(crate) async fn run(mut self) {
        run_connection(&mut self).await;
        self.session.finish().await;
    }
}

impl Connection for UdpTask {
    type Peer = ();

    const CLOSE_AFTER_RETRY_WAIT: bool = false;

    fn session(&mut self) -> &mut Session {
        &mut self.session
    }

    async fn disabled(&mut self) {}

    async fn open(&mut self) -> Result<(PhysLayer, ()), OpenError> {
        let mut shutdown = self.session.shutdown_listener();
        // biased, so a shutdown wins over an open that is ready
        let result = tokio::select! {
            biased;
            _ = shutdown.wait() => return Err(OpenError::Shutdown),
            result = self.factory.open() => result,
        };
        match result {
            Ok(phys) => {
                self.back_off.on_success();
                Ok((phys, ()))
            }
            Err(err) => {
                tracing::error!("{err}");
                Err(OpenError::Retry(self.back_off.on_failure()))
            }
        }
    }

    async fn failed(&mut self, _: (), err: LinkError) -> Duration {
        tracing::warn!("{err}");
        self.back_off.on_failure()
    }
}
