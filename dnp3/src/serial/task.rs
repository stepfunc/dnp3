// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::Listener;
use dnp3_core::app::ExponentialBackOff;
use std::fmt::Display;
use std::future::Future;
use std::time::Duration;

use tokio_serial::SerialStream;

use crate::phys::PhysLayer;
use crate::serial::{PortState, SerialPort, SerialSettings};
use crate::session::connection::{run_connection, Connection, OpenError};
use crate::session::{RoleSession, SessionSettings};
use crate::util::run_state::RunObserver;
use dnp3_core::driver::EndReason;

pub(crate) struct SerialTask<S: RoleSession> {
    session: S,
    port: SerialLink,
}

/// The port and its retry state, which don't depend on the session, so they're compiled once
struct SerialLink {
    path: String,
    serial_settings: SerialSettings,
    /// a port opened before the task ran, used for the first session
    held: Option<SerialStream>,
    back_off: ExponentialBackOff,
    listener: Box<dyn Listener<PortState>>,
}

impl<S: RoleSession> SerialTask<S> {
    /// A task running `session` over `port`, starting with `held` if it was opened already
    pub(crate) fn new(port: SerialPort, held: Option<SerialStream>, session: S) -> Self {
        Self {
            session,
            port: SerialLink {
                path: port.path,
                serial_settings: port.settings,
                held,
                back_off: ExponentialBackOff::new(port.retry),
                listener: port.listener,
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
            // a port opened before the task ran, and never used, is closed before the listener
            // hears of the shutdown
            self.port.held = None;
            self.session.finish().await;
            self.port.listener.update(PortState::Shutdown).get().await;
        }
    }
}

impl SerialLink {
    async fn wait(&mut self, err: impl Display) -> Duration {
        let delay = self.back_off.on_failure();
        tracing::warn!("{} - waiting {} ms to re-open port", err, delay.as_millis());
        self.listener.update(PortState::Wait(delay)).get().await;
        delay
    }

    async fn open(&mut self, stop: &RunObserver) -> Result<PhysLayer, OpenError> {
        let result = match self.held.take() {
            Some(stream) => Ok(stream),
            // opening is synchronous and can't be interrupted, so a stop is looked for before it,
            // by the caller, and after it
            None => crate::serial::open(self.path.as_str(), self.serial_settings),
        };
        match result {
            Err(err) => {
                // a stop requested during the open isn't a failure to report and retry
                if let Some(reason) = stop.stop() {
                    return Err(OpenError::Stop(reason));
                }
                Err(OpenError::Retry(self.wait(err).await))
            }
            Ok(serial) => {
                self.back_off.on_success();
                tracing::info!("serial port open");
                // a stop its callback requests is seen once the session runs
                self.listener.update(PortState::Open).get().await;
                Ok(PhysLayer::serial(serial))
            }
        }
    }
}

impl<S: RoleSession> Connection for SerialTask<S> {
    type Role = S;
    type Peer = ();

    fn session(&mut self) -> &mut S {
        &mut self.session
    }

    async fn disabled(&mut self) {
        self.port.listener.update(PortState::Disabled).get().await;
    }

    async fn open(&mut self) -> Result<(PhysLayer, (), SessionSettings), OpenError> {
        let stop = &self.session.messages().run;
        Ok((self.port.open(stop).await?, (), SessionSettings::default()))
    }

    async fn failed(&mut self, _: (), err: EndReason) -> Duration {
        // we wait here to prevent any kind of rapid retry scenario if the port opens and then immediately fails
        self.port.wait(err).await
    }
}
