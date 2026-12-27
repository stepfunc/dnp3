// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::io::ErrorKind;
use std::net::SocketAddr;

use tracing::Instrument;

use crate::app::{BoxedListener, Shutdown};
use crate::link::LinkErrorMode;
use crate::outstation::session::task::OutstationRunner;
use crate::outstation::{ConnectionState, OutstationApplication};
use crate::phys::PhysLayer;
use crate::session::RoleSession;
use crate::tcp::session_slot::{session_slot, SessionInbox, SessionOffer};
use crate::util::lifecycle::{RunError, StopReason};

/// A connection the server hands to an outstation's [`SessionAdapter`], which ends the session it
/// runs and starts one on this connection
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
    listener: Box<dyn BoxedListener<ConnectionState>>,
    pub(crate) link_error_mode: LinkErrorMode,
    /// the server's address, if it's known before the server binds
    listen: Option<SocketAddr>,
}

impl ServerRoute {
    /// A route, and the sender through which the server hands it connections
    pub(crate) fn create(
        listener: Box<dyn BoxedListener<ConnectionState>>,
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
        task: OutstationRunner<A>,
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
    task: OutstationRunner<A>,
    listener: Box<dyn BoxedListener<ConnectionState>>,
}

impl<A: OutstationApplication> SessionAdapter<A> {
    /// Wait for the server to hand over a connection. Only a shutdown ends this wait: a disabled
    /// outstation still takes its connections, to close them
    async fn wait_for_session(&mut self) -> Result<NewSession, Shutdown> {
        tokio::select! {
            biased;
            () = self.task.run_state().shut_down() => Err(Shutdown::default()),
            session = self.inbox.next() => session.ok_or(Shutdown::default()),
        }
    }

    /// Run a session on a connection that arrived, if the outstation is enabled: report it, run
    /// it until it fails, is stopped or is replaced, close it, and report that it's gone.
    /// Returns the connection that replaced it, if one did
    // an `async fn` would add 136 bytes to the future of `SessionAdapter::run`
    fn run_session(
        &mut self,
        mut session: NewSession,
    ) -> impl Future<Output = Result<Option<NewSession>, Shutdown>> + '_ {
        async move {
            // the run state is read when a connection arrives, a replacement too: if the outstation
            // is enabled, this allows the session to run, whatever disables came before it
            if !self.task.run_state().begin() {
                tracing::warn!("Closing new connection {}: not enabled", session.id);
                return Ok(None);
            }
            let (id, remote) = (session.id, session.remote);
            self.listener.update_boxed(ConnectionState::Connected).await;
            // input that is being handled finishes before a new connection replaces this one,
            // while writes and idle waits stay cancellable
            let result = self
                .task
                .run_until(&mut session.phys, || self.inbox.next())
                .instrument(tracing::info_span!("session", "id" = id, "remote" = ?remote))
                .await;
            // the connection is closed before the listener hears that it's gone
            drop(session);
            self.listener
                .update_boxed(ConnectionState::Disconnected)
                .await;

            match result {
                Ok(Some(new_session)) => {
                    tracing::warn!("closing session {} for new session {}", id, new_session.id);
                    Ok(Some(new_session))
                }
                // shut down, or the server is gone
                Ok(None) | Err(RunError::Stop(StopReason::Shutdown)) => Err(Shutdown::default()),
                // masters come and go, and closing the connection is how one ends its session
                Err(RunError::Io(err)) if err.kind() == ErrorKind::UnexpectedEof => {
                    tracing::info!("session ended: {err}");
                    Ok(None)
                }
                Err(err @ (RunError::Link(_) | RunError::Io(_))) => {
                    tracing::warn!("session error: {}", err);
                    Ok(None)
                }
                Err(RunError::Stop(StopReason::Disable)) => {
                    tracing::info!("communication disabled");
                    Ok(None)
                }
            }
        }
    }

    /// Run until shut down
    // an `async fn` would hold `self` twice: 720 more bytes
    pub(crate) fn run(mut self) -> impl Future<Output = ()> {
        async move {
            let Err(Shutdown { .. }) = self.run_sessions().await;
        }
    }

    /// Serve connections from the server, one at a time, until shut down
    async fn run_sessions(&mut self) -> Result<!, Shutdown> {
        loop {
            let mut session = self.wait_for_session().await?;
            // a connection that replaces a session is served next, without waiting
            while let Some(replacement) = self.run_session(session).await? {
                session = replacement;
            }
        }
    }
}
