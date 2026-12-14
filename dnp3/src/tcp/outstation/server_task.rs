// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::net::SocketAddr;

use tracing::Instrument;

use crate::app::{Listener, Shutdown};
use crate::link::LinkErrorMode;
use crate::outstation::session::task::OutstationTask;
use crate::outstation::{ConnectionState, OutstationApplication};
use crate::phys::PhysLayer;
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
    /// Wait for the server to hand over a connection, applying the decode levels the handle sets
    /// meanwhile. Only a shutdown ends this wait: a disabled outstation still takes its
    /// connections, to close them
    async fn wait_for_session(&mut self) -> Result<NewSession, Shutdown> {
        loop {
            let messages = self.task.messages();
            let level = tokio::select! {
                biased;
                () = messages.run.shut_down() => return Err(Shutdown::default()),
                session = self.inbox.next() => {
                    // one level with each connection, as with each read, so a peer that keeps
                    // connecting to a disabled outstation can't starve its handle
                    if let Some(level) = messages.take_ready().await {
                        self.task.process_offline(level);
                    }
                    return session.ok_or(Shutdown::default());
                }
                level = messages.queue.recv() => level.ok_or(Shutdown::default())?,
            };
            self.task.process_offline(level);
        }
    }

    async fn run_one_session(&mut self, io: &mut PhysLayer) -> Result<NewSession, RunError> {
        // Let input that is being handled finish before switching to a new connection, while
        // keeping writes and idle waits cancellable.
        Ok(self
            .task
            .run_until(io, None, || self.inbox.next())
            .await?
            .ok_or(Shutdown::default())?)
    }

    /// Run a session that arrived, if the outstation is enabled, returning the connection that
    /// replaced it, if one did
    // an `async fn` would add 136 bytes to the future of a TCP server's outstation channel
    pub(crate) fn run_new_session(
        &mut self,
        mut session: NewSession,
    ) -> impl Future<Output = Result<Option<NewSession>, Shutdown>> + '_ {
        async move {
            // the run state is read when a connection arrives, a replacement too: if the outstation
            // is enabled, this allows the session to run, whatever disables came before it
            if !self.task.messages().run.begin() {
                tracing::warn!("Ignoring new connection while disabled: {}", session.id);
                return Ok(None);
            }
            let (id, remote) = (session.id, session.remote);
            self.listener.update(ConnectionState::Connected).get().await;
            let result = self
                .run_one_session(&mut session.phys)
                .instrument(tracing::info_span!("session", "id" = id, "remote" = ?remote))
                .await;
            // the connection is closed before the listener hears that it's gone
            drop(session);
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
                Err(RunError::Stop(StopReason::Disable)) => {
                    tracing::info!("communication disabled");
                    Ok(None)
                }
            }
        }
    }

    /// Run until shut down, then drain the outstation's request queue
    // an `async fn` would hold `self` twice: 720 more bytes
    pub(crate) fn run(mut self) -> impl Future<Output = ()> {
        async move {
            let Err(Shutdown { .. }) = self.run_sessions().await;
            self.task.finish().await;
        }
    }

    /// Serve connections from the server, one at a time, until shut down
    async fn run_sessions(&mut self) -> Result<!, Shutdown> {
        let mut session = None;

        loop {
            // a replacement connection can win over a shutdown request; don't start another
            // `Connected` callback for it
            if self.task.messages().run.stop() == Some(StopReason::Shutdown) {
                return Err(Shutdown::default());
            }
            session = match session {
                None => Some(self.wait_for_session().await?),
                Some(s) => self.run_new_session(s).await?,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::Poll;

    use dnp3_core::outstation::database::Database;
    use dnp3_core::outstation::OutstationTransport;

    use super::*;
    use crate::app::NullListener;
    use crate::decode::DecodeLevel;
    use crate::outstation::database::{DatabaseConfig, EventBufferConfig};
    use crate::outstation::session::task::ChannelSetup;
    use crate::outstation::OutstationChannelConfig;
    use crate::util::channel::DEFAULT_QUEUE_SIZE;
    use crate::util::test_support::{outstation_config, poll_once, watchdog, NullApplication};

    // catches an idle outstation that takes the connection it's handed without taking a decode
    // level with it: while connections keep arriving, as for a disabled outstation that closes
    // each one, a full handle queue would never gain a slot
    #[tokio::test]
    async fn a_connection_handed_over_takes_one_queued_decode_level_with_it() {
        watchdog(async {
            let database = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(0)));
            let (mut setup, handle) = ChannelSetup::new(OutstationChannelConfig::default());
            setup
                .add_outstation(outstation_config(1024, 1), database, |_| NullApplication)
                .unwrap();
            let transport = OutstationTransport::stream(LinkErrorMode::Close);
            let task = setup.into_task(transport);
            let (route, offer) =
                ServerRoute::create(NullListener::create(), LinkErrorMode::Close, None);
            let mut adapter = route.into_adapter(task);

            // both are ready when the outstation looks: a full queue and a connection
            let level = DecodeLevel::nothing();
            for _ in 0..DEFAULT_QUEUE_SIZE.get() {
                handle.set_decode_level(level).await.unwrap();
            }
            let (stream, _peer) = tokio::io::duplex(16);
            let remote = "127.0.0.1:20000".parse().unwrap();
            offer
                .offer(NewSession::new(7, remote, PhysLayer::duplex(stream)))
                .unwrap();

            assert_eq!(adapter.wait_for_session().await.unwrap().id, 7);
            // one slot of the queue is free, and only one
            let set = poll_once(pin!(handle.set_decode_level(level)));
            assert_eq!(set, Poll::Ready(Ok(())));
            assert!(poll_once(pin!(handle.set_decode_level(level))).is_pending());
        })
        .await;
    }
}
