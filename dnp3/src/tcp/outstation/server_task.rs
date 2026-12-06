// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;

use tracing::Instrument;

use crate::app::{Listener, Shutdown};
use crate::link::LinkErrorMode;
use crate::outstation::session::task::OutstationTask;
use crate::outstation::{ConnectionState, OutstationApplication};
use crate::phys::PhysLayer;
use crate::tcp::session_slot::{session_slot, SessionInbox, SessionOffer};
use crate::util::lifecycle::{Enabled, RunError, StopReason};

/// message that gets sent to OutstationTaskAdapter when
/// it needs to switch to a new session
#[derive(Debug)]
pub(crate) struct NewSession {
    pub(crate) id: u64,
    /// the peer's socket address, which the session's span names
    pub(crate) remote: SocketAddr,
    pub(crate) phys: PhysLayer,
}

impl NewSession {
    pub(crate) fn new(id: u64, remote: SocketAddr, phys: PhysLayer) -> Self {
        Self { id, remote, phys }
    }
}

/// What an outstation added to a server needs to receive its connections, before it runs
pub(crate) struct ServerRoute {
    inbox: SessionInbox,
    listener: Box<dyn Listener<ConnectionState>>,
    pub(crate) link_error_mode: LinkErrorMode,
    /// the server's address, if it's known before the server binds
    listen: Option<SocketAddr>,
}

impl ServerRoute {
    /// A route, and the sender through which the server hands it connections
    pub(crate) fn create(
        listener: Box<dyn Listener<ConnectionState>>,
        link_error_mode: LinkErrorMode,
        listen: Option<SocketAddr>,
    ) -> (Self, SessionOffer) {
        let (offer, inbox) = session_slot();
        let route = Self {
            inbox,
            listener,
            link_error_mode,
            listen,
        };
        (route, offer)
    }

    /// The span of the outstation on this route. It names no link address: a connection can
    /// carry several, as on a multi-drop line, so each session's span names its peer instead
    pub(crate) fn span(&self) -> tracing::Span {
        match self.listen {
            Some(listen) => tracing::info_span!("dnp3-outstation-tcp", "listen" = ?listen),
            None => tracing::info_span!("dnp3-outstation-tcp"),
        }
    }

    pub(crate) fn into_adapter<A: OutstationApplication>(
        self,
        task: OutstationTask<A>,
    ) -> SessionAdapter<A> {
        SessionAdapter {
            inbox: self.inbox,
            task,
            listener: self.listener,
        }
    }
}

/// Wraps an outstation task allowing it to receive new physical layers from a server component
pub(crate) struct SessionAdapter<A: OutstationApplication> {
    inbox: SessionInbox,
    task: OutstationTask<A>,
    listener: Box<dyn Listener<ConnectionState>>,
}

impl<A: OutstationApplication> SessionAdapter<A> {
    async fn wait_for_session(&mut self) -> Result<NewSession, Shutdown> {
        loop {
            tokio::select! {
                session = self.inbox.next() => {
                    return session.ok_or(Shutdown::default());
                }
                ret = self.task.process_next_message() => {
                    if let Err(StopReason::Shutdown) = ret {
                        return Err(Shutdown::default());
                    }
                }
            }
        }
    }

    async fn run_one_session(&mut self, io: &mut PhysLayer) -> Result<NewSession, RunError> {
        // Let input that is being handled finish before switching to a new connection, while
        // keeping writes and idle waits cancellable.
        Ok(self
            .task
            .run_until(io, None, self.inbox.next())
            .await?
            .ok_or(Shutdown::default())?)
    }

    pub(crate) async fn run_new_session(
        &mut self,
        mut session: NewSession,
    ) -> Result<Option<NewSession>, Shutdown> {
        let (id, remote) = (session.id, session.remote);
        self.listener.update(ConnectionState::Connected).get().await;
        let result = self
            .run_one_session(&mut session.phys)
            .instrument(tracing::info_span!("session", "id" = id, "remote" = ?remote))
            .await;
        self.listener
            .update(ConnectionState::Disconnected)
            .get()
            .await;

        match result {
            Ok(new_session) => {
                tracing::warn!("closing session {} for new session {}", id, new_session.id);
                // go to next iteration with a new session
                Ok(Some(new_session))
            }
            Err(err @ (RunError::Link(_) | RunError::Io(_))) => {
                // go to next iteration to get a new session
                tracing::warn!("session error: {}", err);
                Ok(None)
            }
            Err(RunError::Stop(StopReason::Shutdown)) => Err(Shutdown::default()),
            Err(RunError::Stop(StopReason::Disable)) => Ok(None),
        }
    }

    /// Run until shut down, then drain the outstation's request queue
    #[expect(
        clippy::manual_async_fn,
        reason = "an async fn's future holds `self` twice, as its argument and as a local"
    )]
    pub(crate) fn run(mut self) -> impl Future<Output = ()> {
        async move {
            let Err(Shutdown { .. }) = self.run_sessions().await;
            self.task.finish().await;
        }
    }

    /// Serve connections from the server, one at a time, until shut down
    async fn run_sessions(&mut self) -> Result<Infallible, Shutdown> {
        let mut session = None;

        loop {
            // a replacement connection can win over a shutdown request; don't start another
            // `Connected` callback for it
            if self.task.is_shutdown() {
                return Err(Shutdown::default());
            }
            match session.take() {
                None => {
                    session.replace(self.wait_for_session().await?);
                }
                Some(s) => {
                    if self.task.enabled() == Enabled::Yes {
                        if let Some(s) = self.run_new_session(s).await? {
                            session.replace(s);
                        }
                    } else {
                        tracing::warn!("Ignoring new connection while disabled: {}", s.id);
                    }
                }
            }
        }
    }
}
