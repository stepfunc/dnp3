// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Hands an outstation the newest connection its server accepted for it
//!
//! The server [`offer`](SessionOffer::offer)s each connection without waiting. A connection the
//! outstation hasn't taken yet is replaced by a newer one and closed, since the outstation would
//! only replace it with the newer one anyway. The outstation takes the newest with
//! [`next`](SessionInbox::next). Each side can tell when the other is gone.

use crate::app::Shutdown;
#[cfg(feature = "enable-tls")]
use std::future::Future;
use std::sync::{Arc, Weak};

use tokio::sync::watch;

use crate::tcp::server_task::NewSession;

/// The server's side: offers connections
pub(crate) struct SessionOffer {
    slot: Arc<watch::Sender<Option<NewSession>>>,
}

/// The outstation's side: takes the newest connection offered
pub(crate) struct SessionInbox {
    // weak, so that the server dropping its side ends `next`
    slot: Weak<watch::Sender<Option<NewSession>>>,
    changes: watch::Receiver<Option<NewSession>>,
}

/// An empty slot, and its two sides
pub(crate) fn session_slot() -> (SessionOffer, SessionInbox) {
    let (sender, changes) = watch::channel(None);
    let slot = Arc::new(sender);
    let inbox = SessionInbox {
        slot: Arc::downgrade(&slot),
        changes,
    };
    (SessionOffer { slot }, inbox)
}

impl SessionOffer {
    /// Offer `session`, closing one the outstation hasn't taken yet. Fails, closing `session`, if
    /// the outstation is gone.
    pub(crate) fn offer(&self, session: NewSession) -> Result<(), Shutdown> {
        if self.slot.is_closed() {
            return Err(Shutdown::default());
        }
        // the connection replaced, if any, is dropped here
        drop(self.slot.send_replace(Some(session)));
        Ok(())
    }

    /// True once the outstation has dropped its side
    pub(crate) fn is_closed(&self) -> bool {
        self.slot.is_closed()
    }

    /// A future that ends once the outstation drops its side, which owns what it needs, so that a
    /// task can wait on it. Until it's dropped, the outstation sees the server as present.
    #[cfg(feature = "enable-tls")]
    pub(crate) fn closed(&self) -> impl Future<Output = ()> + Send + 'static {
        let slot = self.slot.clone();
        async move { slot.closed().await }
    }
}

impl SessionInbox {
    /// The newest connection offered, waiting for one, or `None` once the server is gone
    ///
    /// Cancel safe: a connection is taken only after the last wait.
    pub(crate) async fn next(&mut self) -> Option<NewSession> {
        loop {
            if let Some(session) = self.take() {
                return Some(session);
            }
            // fails once the server has dropped its side
            self.changes.changed().await.ok()?;
        }
    }

    /// The connection offered, if any, leaving the slot empty
    fn take(&mut self) -> Option<NewSession> {
        let slot = self.slot.upgrade()?;
        let mut session = None;
        // taking isn't a change anyone waits for, so it doesn't wake the inbox; an offer made since
        // the inbox last looked still does, which can only wake it once more to an empty slot
        slot.send_if_modified(|offered| {
            session = offered.take();
            false
        });
        session
    }
}

impl Drop for SessionInbox {
    /// A connection offered but not taken is closed with the outstation that would have taken it
    fn drop(&mut self) {
        drop(self.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::net::SocketAddr;

    use tokio::io::{AsyncReadExt, DuplexStream};

    use crate::phys::PhysLayer;
    use crate::util::test_support::watchdog;

    /// A session with `id`, and the far end of its connection
    fn session(id: u64) -> (NewSession, DuplexStream) {
        let (near, far) = tokio::io::duplex(64);
        let remote = SocketAddr::from(([127, 0, 0, 1], 20000));
        (NewSession::new(id, remote, PhysLayer::duplex(near)), far)
    }

    /// The far end reads the end of the stream: its session was dropped
    async fn assert_closed(far: &mut DuplexStream) {
        let mut buffer = [0; 1];
        assert_eq!(far.read(&mut buffer).await.unwrap(), 0);
    }

    // catches a slot that keeps the oldest connection, or queues every one, or leaves a replaced
    // connection open
    #[tokio::test]
    async fn the_newest_connection_replaces_one_not_yet_taken_and_closes_it() {
        watchdog(async {
            let (offer, mut inbox) = session_slot();
            let (first, mut first_far) = session(1);
            let (second, _second_far) = session(2);
            offer.offer(first).unwrap();
            offer.offer(second).unwrap();
            assert_closed(&mut first_far).await;
            assert_eq!(inbox.next().await.unwrap().id, 2);
        })
        .await;
    }

    // catches a take that wakes the inbox itself, so it spins on an empty slot instead of waiting,
    // and a wakeup lost to the take, so a connection offered after it waits forever
    #[tokio::test(start_paused = true)]
    async fn a_connection_offered_after_a_take_is_the_next_one() {
        watchdog(async {
            let (offer, mut inbox) = session_slot();
            offer.offer(session(1).0).unwrap();
            assert_eq!(inbox.next().await.unwrap().id, 1);

            let next = tokio::spawn(async move { inbox.next().await.map(|x| x.id) });
            // the paused clock advances only once every task waits, which a spinning inbox never
            // does
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            offer.offer(session(2).0).unwrap();
            assert_eq!(next.await.unwrap(), Some(2));
        })
        .await;
    }

    // catches a server that keeps offering to an outstation that is gone, and a connection left open
    // after the outstation that would have taken it is gone
    #[tokio::test]
    async fn the_offer_side_sees_the_outstation_go() {
        watchdog(async {
            let (offer, inbox) = session_slot();
            assert!(!offer.is_closed());
            let (pending, mut pending_far) = session(1);
            offer.offer(pending).unwrap();
            drop(inbox);
            // the connection offered but never taken closes with the outstation
            assert_closed(&mut pending_far).await;
            #[cfg(feature = "enable-tls")]
            offer.closed().await;
            assert!(offer.is_closed());
            let (refused, mut far) = session(2);
            assert_eq!(offer.offer(refused), Err(Shutdown::default()));
            assert_closed(&mut far).await;
        })
        .await;
    }

    // catches an outstation that keeps waiting for connections from a server that is gone
    #[tokio::test]
    async fn the_inbox_side_sees_the_server_go() {
        watchdog(async {
            let (offer, mut inbox) = session_slot();
            let next = tokio::spawn(async move { inbox.next().await.map(|x| x.id) });
            tokio::task::yield_now().await;
            drop(offer);
            assert_eq!(next.await.unwrap(), None);
        })
        .await;
    }
}
