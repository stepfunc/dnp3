// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::num::NonZeroUsize;
use tokio::sync::mpsc::error::TryRecvError;

use crate::app::Shutdown;
use crate::util::shutdown::{shutdown_signal, ShutdownListener, ShutdownSignal};

/// How many requests a queue holds unless configured otherwise
pub(crate) const DEFAULT_QUEUE_SIZE: NonZeroUsize = NonZeroUsize::MIN.saturating_add(15);

/// Create a queue from API handles to a task, with a shutdown signal
///
/// It holds `size` values, at most what Tokio supports. Shutdown is requested by
/// [`RequestSender::shutdown`] on any clone, or by dropping every clone.
pub(crate) fn request_queue<T>(size: NonZeroUsize) -> (RequestSender<T>, RequestReceiver<T>) {
    let (tx, rx) = tokio::sync::mpsc::channel(size.get().min(tokio::sync::Semaphore::MAX_PERMITS));
    let (signal, listener) = shutdown_signal();
    (
        RequestSender { inner: tx, signal },
        RequestReceiver {
            inner: rx,
            listener,
        },
    )
}

/// Sending half of [`request_queue`]
pub(crate) struct RequestSender<T> {
    inner: tokio::sync::mpsc::Sender<T>,
    signal: ShutdownSignal,
}

/// Receiving half of [`request_queue`], owned by the task
pub(crate) struct RequestReceiver<T> {
    inner: tokio::sync::mpsc::Receiver<T>,
    listener: ShutdownListener,
}

impl<T> Clone for RequestSender<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            signal: self.signal.clone(),
        }
    }
}

impl<T> std::fmt::Debug for RequestSender<T> {
    fn fmt(&self, fmt: &mut std::fmt::Formatter) -> std::fmt::Result {
        fmt.debug_struct("RequestSender")
            .field("inner", &self.inner)
            .field("shutdown", &self.signal.is_shutdown())
            .finish()
    }
}

impl<T> RequestSender<T> {
    /// Fails once shutdown was requested. A value accepted here is either received or dropped by
    /// [`RequestReceiver::close_and_drain`].
    pub(crate) async fn send(&self, value: T) -> Result<(), Shutdown> {
        // without this, a call made right after `shutdown` returns would be accepted while the
        // task hasn't yet closed its queue
        if self.signal.is_shutdown() {
            return Err(Shutdown::default());
        }
        self.inner
            .send(value)
            .await
            .map_err(|_| Shutdown::default())
    }

    /// Send the value `build` makes if the queue has room now, calling `build` only then
    ///
    /// Refused with `Full` while the queue is full, and with `Closed` once shutdown was requested
    /// or the task closed its queue. A refused call never calls `build`.
    #[cfg_attr(
        all(not(feature = "ffi"), not(test)),
        expect(dead_code, reason = "only the FFI bridge sends without waiting")
    )]
    pub(crate) fn try_send_with(
        &self,
        build: impl FnOnce() -> T,
    ) -> Result<(), tokio::sync::mpsc::error::TrySendError<()>> {
        // as in `send`: the task may not have closed its queue yet
        if self.signal.is_shutdown() {
            return Err(tokio::sync::mpsc::error::TrySendError::Closed(()));
        }
        let permit = self.inner.try_reserve()?;
        permit.send(build());
        Ok(())
    }

    /// Request shutdown. Calling it again, or after the task has ended, does nothing.
    pub(crate) fn shutdown(&self) {
        self.signal.shutdown();
    }

    /// True once shutdown was requested through any sender
    pub(crate) fn is_shutdown(&self) -> bool {
        self.signal.is_shutdown()
    }

    /// An observer of this queue's shutdown signal
    pub(crate) fn listener(&self) -> ShutdownListener {
        self.signal.listener()
    }

    /// Wait for the reply to a request already sent: its result, or `Shutdown` if no reply can
    /// come
    ///
    /// A request carries the sending half of `reply`. Waiting on `reply` alone can hang when the
    /// task is dropped without draining its queue, as a Tokio runtime teardown does. A request
    /// published through a slot taken before the receiver was dropped is never dropped itself
    /// (tokio-rs/tokio#7714), so its reply sender lives on. Every `send` takes a slot and then
    /// publishes into it. So a caller whose wait runs outside the torn-down runtime can hang:
    /// blocking binding calls, or Rust futures on another executor.
    ///
    /// Waiting also for the queue to close ends that wait, and changes no result: once its queue
    /// is closed, a task fails every request with `Shutdown`. A reply sent before the close still
    /// wins.
    pub(crate) async fn reply<R, E: From<Shutdown>>(
        &self,
        reply: tokio::sync::oneshot::Receiver<Result<R, E>>,
    ) -> Result<R, E> {
        tokio::select! {
            // a reply sent before the queue closed wins
            biased;
            x = reply => x.unwrap_or_else(|_| Err(Shutdown::default().into())),
            _ = self.inner.closed() => Err(Shutdown::default().into()),
        }
    }
}

impl<T> RequestReceiver<T> {
    /// Receive the next value, or fail once shutdown is requested, even with values still queued
    pub(crate) async fn receive(&mut self) -> Result<T, Shutdown> {
        tokio::select! {
            biased;
            _ = self.listener.wait() => Err(Shutdown::default()),
            x = self.inner.recv() => x.ok_or(Shutdown::default()),
        }
    }

    /// Receive a value already queued without waiting, `None` if none is, or fail once shutdown
    /// is requested, even with values still queued
    ///
    /// It doesn't spend the task's cooperative budget, so a task that takes values this way in a
    /// loop spends it itself, or a queue that is always ready keeps other tasks from running.
    pub(crate) fn try_receive(&mut self) -> Result<Option<T>, Shutdown> {
        if self.is_shutdown() {
            return Err(Shutdown::default());
        }
        match self.inner.try_recv() {
            Ok(x) => Ok(Some(x)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(Shutdown::default()),
        }
    }

    /// How many values are queued
    pub(crate) fn queued(&self) -> usize {
        self.inner.len()
    }

    /// True once shutdown is requested, or every sender is dropped
    pub(crate) fn is_shutdown(&self) -> bool {
        self.listener.is_shutdown()
    }

    /// Wait until shutdown is requested, or every sender is dropped
    pub(crate) async fn wait_for_shutdown(&mut self) {
        self.listener.wait().await
    }

    /// Another observer of this queue's shutdown signal, for waits that don't poll the queue
    pub(crate) fn listener(&self) -> ShutdownListener {
        self.listener.clone()
    }

    /// Close the queue and drop everything in it, as [`Self::drain`] does. Consumes the receiver:
    /// nothing can be received afterwards.
    pub(crate) async fn close_and_drain(mut self) {
        self.drain().await;
    }

    /// Close the queue and drop everything in it, including values published by senders that
    /// already held a slot when it closed. A queue already drained stays empty, so draining it
    /// again returns at once
    pub(crate) async fn drain(&mut self) {
        self.inner.close();
        // `recv` rather than `try_recv`: while a slot is outstanding this must yield so its holder
        // can publish, and `try_recv` can block the thread
        while self.inner.recv().await.is_some() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_support::watchdog;
    use tokio::sync::mpsc::error::{TryRecvError, TrySendError};

    // catches a non-blocking send without the shutdown check, and one that builds its value
    // before it knows it will send it
    #[test]
    fn try_send_after_shutdown_refuses_without_building() {
        let (tx, _rx) = request_queue::<u8>(DEFAULT_QUEUE_SIZE);
        tx.shutdown();
        let mut built = false;
        let result = tx.try_send_with(|| {
            built = true;
            1
        });
        assert_eq!(result, Err(TrySendError::Closed(())));
        assert!(!built);
    }

    // catches a non-blocking send that builds its value before reserving a slot
    #[test]
    fn try_send_on_a_full_queue_refuses_without_building() {
        let (tx, mut rx) = request_queue::<u8>(NonZeroUsize::MIN);
        assert_eq!(tx.try_send_with(|| 1), Ok(()));
        let mut built = false;
        let result = tx.try_send_with(|| {
            built = true;
            2
        });
        assert_eq!(result, Err(TrySendError::Full(())));
        assert!(!built);
        assert_eq!(rx.inner.try_recv(), Ok(1));
    }

    // catches a non-blocking send that misreports a receiver dropped without a shutdown request,
    // as a runtime teardown leaves it
    #[test]
    fn try_send_after_the_receiver_is_dropped_refuses_without_building() {
        let (tx, rx) = request_queue::<u8>(DEFAULT_QUEUE_SIZE);
        drop(rx);
        let mut built = false;
        let result = tx.try_send_with(|| {
            built = true;
            1
        });
        assert_eq!(result, Err(TrySendError::Closed(())));
        assert!(!built);
    }

    // catches an accepted non-blocking send that loses its value
    #[test]
    fn try_send_with_room_queues_the_value() {
        let (tx, mut rx) = request_queue::<u8>(DEFAULT_QUEUE_SIZE);
        assert_eq!(tx.try_send_with(|| 7), Ok(()));
        assert_eq!(rx.inner.try_recv(), Ok(7));
        assert_eq!(rx.inner.try_recv(), Err(TryRecvError::Empty));
    }

    // catches a queue size passed to Tokio unclamped, which panics above its maximum
    #[test]
    fn the_largest_queue_size_is_clamped() {
        let _queue = request_queue::<u8>(NonZeroUsize::MAX);
    }

    // catches a send without the shutdown check: the task hasn't closed its queue yet
    #[tokio::test]
    async fn send_after_shutdown_fails_without_queuing() {
        watchdog(async {
            let (tx, mut rx) = request_queue::<u8>(DEFAULT_QUEUE_SIZE);
            tx.shutdown();
            assert_eq!(tx.send(1).await, Err(Shutdown::default()));
            assert_eq!(
                rx.inner.try_recv(),
                Err(tokio::sync::mpsc::error::TryRecvError::Empty)
            );
        })
        .await;
    }

    // catches a receive that takes queued values before observing shutdown
    #[tokio::test]
    async fn receive_fails_after_shutdown_with_values_queued() {
        watchdog(async {
            let (tx, mut rx) = request_queue::<u8>(DEFAULT_QUEUE_SIZE);
            tx.send(1).await.unwrap();
            tx.shutdown();
            assert_eq!(rx.receive().await, Err(Shutdown::default()));
        })
        .await;
    }

    // catches treating one dropped clone as shutdown
    #[tokio::test]
    async fn dropping_one_sender_leaves_the_others_working() {
        watchdog(async {
            let (tx, mut rx) = request_queue::<u8>(DEFAULT_QUEUE_SIZE);
            let clone = tx.clone();
            drop(tx);
            clone.send(1).await.unwrap();
            assert_eq!(rx.receive().await, Ok(1));
            drop(clone);
            assert_eq!(rx.receive().await, Err(Shutdown::default()));
        })
        .await;
    }

    // catches a drain that doesn't close the queue: the blocked sender would get a slot
    #[tokio::test]
    async fn drain_releases_a_sender_blocked_on_a_full_queue() {
        watchdog(async {
            let (tx, rx) = request_queue::<u8>(DEFAULT_QUEUE_SIZE);
            while tx.inner.try_send(0).is_ok() {}
            let blocked = tokio::spawn({
                let tx = tx.clone();
                async move { tx.send(1).await }
            });
            tokio::task::yield_now().await;
            rx.close_and_drain().await;
            assert_eq!(blocked.await.unwrap(), Err(Shutdown::default()));
        })
        .await;
    }

    // catches a `try_recv` drain, which stops while a slot is outstanding and strands the value
    // published with it
    #[tokio::test]
    async fn drain_drops_a_value_published_with_a_slot_held_across_the_close() {
        watchdog(async {
            let (tx, rx) = request_queue::<tokio::sync::oneshot::Sender<()>>(DEFAULT_QUEUE_SIZE);
            let permit = tx.inner.reserve().await.unwrap();
            let (reply, mut caller) = tokio::sync::oneshot::channel();
            let publish = async move {
                tokio::task::yield_now().await;
                permit.send(reply);
            };
            tokio::join!(rx.close_and_drain(), publish);
            assert_eq!(
                caller.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed)
            );
        })
        .await;
    }

    type Reply = tokio::sync::oneshot::Sender<Result<u8, Shutdown>>;

    // The runtime-teardown case: the task's receiver is dropped without a drain, then a caller
    // that had already reserved a slot publishes its request. Nothing will ever drop that
    // request or its reply sender, so a `reply` that waited only for the answer would hang here.
    #[tokio::test]
    async fn reply_fails_when_the_receiver_is_dropped_without_a_drain() {
        watchdog(async {
            let (tx, rx) = request_queue::<Reply>(DEFAULT_QUEUE_SIZE);
            let permit = tx.inner.reserve().await.unwrap();
            drop(rx);
            let (reply, caller) = tokio::sync::oneshot::channel();
            permit.send(reply);
            assert_eq!(tx.reply(caller).await, Err(Shutdown::default()));
        })
        .await;
    }

    // The task answers, then its queue closes, so when the caller waits both the answer and the
    // close are ready. The caller must get the answer. Fails if `reply` checks for the close
    // first.
    #[tokio::test]
    async fn reply_sent_before_the_queue_closed_is_returned() {
        watchdog(async {
            let (tx, mut rx) = request_queue::<Reply>(DEFAULT_QUEUE_SIZE);
            let (reply, caller) = tokio::sync::oneshot::channel();
            tx.send(reply).await.unwrap();
            rx.receive().await.unwrap().send(Ok(7)).unwrap();
            drop(rx);
            assert_eq!(tx.reply(caller).await, Ok(7));
        })
        .await;
    }
}
