// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::{ready, Future};
use std::num::NonZeroUsize;

use tokio::sync::watch;

use crate::app::Shutdown;
use crate::decode::DecodeLevel;
use crate::util::run_state::{run_state, RunControl, RunObserver};

/// How many requests a queue holds unless configured otherwise
pub(crate) const DEFAULT_QUEUE_SIZE: NonZeroUsize = NonZeroUsize::new(16).unwrap();

/// Create a queue from API handles to a task, with the run state of the channel, which starts
/// disabled
///
/// It holds `size` values, at most what Tokio supports. Shutdown is requested through
/// [`RequestSender::control`] on any clone, or by dropping every clone.
pub(crate) fn request_queue<T>(
    size: NonZeroUsize,
    level: DecodeLevel,
) -> (RequestSender<T>, RequestReceiver<T>) {
    let (tx, queue) =
        tokio::sync::mpsc::channel(size.get().min(tokio::sync::Semaphore::MAX_PERMITS));
    let (control, run) = run_state();
    let (level, observed) = watch::channel(level);
    let sender = RequestSender {
        inner: tx,
        control,
        level,
    };
    let receiver = RequestReceiver {
        run,
        level: observed,
        queue,
    };
    (sender, receiver)
}

/// Sending half of [`request_queue`], which also enables, disables and shuts down the channel
pub(crate) struct RequestSender<T> {
    inner: tokio::sync::mpsc::Sender<T>,
    control: RunControl,
    level: watch::Sender<DecodeLevel>,
}

/// Receiving half of [`request_queue`], owned by the task: separate fields, so a task can wait on the
/// run state and the queue at once
pub(crate) struct RequestReceiver<T> {
    /// the channel's run state, as its task observes it
    pub(crate) run: RunObserver,
    /// the decode level the handles set last
    pub(crate) level: watch::Receiver<DecodeLevel>,
    /// what the handles sent. It gives `None` once every sender is dropped, which shuts the
    /// channel down, so a task that receives one stops as shut down
    pub(crate) queue: tokio::sync::mpsc::Receiver<T>,
}

impl<T> Clone for RequestSender<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            control: self.control.clone(),
            level: self.level.clone(),
        }
    }
}

impl<T> std::fmt::Debug for RequestSender<T> {
    fn fmt(&self, fmt: &mut std::fmt::Formatter) -> std::fmt::Result {
        fmt.debug_struct("RequestSender")
            .field("inner", &self.inner)
            .field("shutdown", &self.control.is_shutdown())
            .finish()
    }
}

impl<T> RequestSender<T> {
    /// Fails once shutdown was requested. A value accepted here is either received or dropped by
    /// [`RequestReceiver::close_and_drain`].
    pub(crate) async fn send(&self, value: T) -> Result<(), Shutdown> {
        // without this, a call made right after `shutdown` returns would be accepted while the
        // task hasn't yet closed its queue
        if self.control.is_shutdown() {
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
        if self.control.is_shutdown() {
            return Err(tokio::sync::mpsc::error::TrySendError::Closed(()));
        }
        let permit = self.inner.try_reserve()?;
        permit.send(build());
        Ok(())
    }

    /// The channel's run state: enables it, disables it and shuts it down
    pub(crate) fn control(&self) -> &RunControl {
        &self.control
    }

    /// Set the decode level, which the task takes at its next step
    pub(crate) fn set_decode_level(&self, level: DecodeLevel) {
        self.level.send_replace(level);
    }

    /// The decode level set last
    pub(crate) fn decode_level(&self) -> DecodeLevel {
        *self.level.borrow()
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
    /// is closed, a task fails every request with `Shutdown`. A reply sent before the close is
    /// returned.
    pub(crate) async fn reply<R, E: From<Shutdown>>(
        &self,
        reply: tokio::sync::oneshot::Receiver<Result<R, E>>,
    ) -> Result<R, E> {
        reply_or_closed(reply, self.inner.closed()).await
    }
}

/// The result `reply` receives, or `Shutdown` if it can't receive one: its sender was dropped, or
/// `closed` completed with no reply sent
async fn reply_or_closed<R, E, F>(
    mut reply: tokio::sync::oneshot::Receiver<Result<R, E>>,
    closed: F,
) -> Result<R, E>
where
    E: From<Shutdown>,
    F: Future<Output = ()>,
{
    tokio::select! {
        biased;
        result = &mut reply => result.ok(),
        // the task can reply and then close its queue after `reply` was polled and before `closed`
        // is, so look again
        () = closed => reply.try_recv().ok(),
    }
    .unwrap_or_else(|| Err(Shutdown::default().into()))
}

impl<T> RequestReceiver<T> {
    /// The next value if one is queued now, without waiting for one
    pub(crate) async fn take_ready(&mut self) -> Option<T> {
        // `recv` polled once rather than `try_recv`, which can block the thread
        tokio::select! {
            biased;
            value = self.queue.recv() => value,
            () = ready(()) => None,
        }
    }

    /// Close the queue and drop everything in it, including values published by senders that
    /// already held a slot when it closed. Consumes the receiver: nothing can be received
    /// afterwards.
    pub(crate) async fn close_and_drain(mut self) {
        self.queue.close();
        // `recv` rather than `try_recv`: while a slot is outstanding this must yield so its holder
        // can publish, and `try_recv` can block the thread
        while self.queue.recv().await.is_some() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_support::{poll_once, watchdog, WallClockBound};
    use std::future::pending;
    use std::pin::pin;
    use std::task::Poll;
    use tokio::sync::mpsc::error::{TryRecvError, TrySendError};

    // catches a non-blocking send without the shutdown check, and one that builds its value
    // before it knows it will send it
    #[test]
    fn try_send_after_shutdown_refuses_without_building() {
        let _bound = WallClockBound::new();
        let (tx, _rx) = request_queue::<u8>(DEFAULT_QUEUE_SIZE, DecodeLevel::nothing());
        tx.control().shutdown();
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
        let (tx, mut rx) = request_queue::<u8>(NonZeroUsize::MIN, DecodeLevel::nothing());
        assert_eq!(tx.try_send_with(|| 1), Ok(()));
        let mut built = false;
        let result = tx.try_send_with(|| {
            built = true;
            2
        });
        assert_eq!(result, Err(TrySendError::Full(())));
        assert!(!built);
        assert_eq!(rx.queue.try_recv(), Ok(1));
    }

    // catches a non-blocking send that misreports a receiver dropped without a shutdown request,
    // as a runtime teardown leaves it
    #[test]
    fn try_send_after_the_receiver_is_dropped_refuses_without_building() {
        let (tx, rx) = request_queue::<u8>(DEFAULT_QUEUE_SIZE, DecodeLevel::nothing());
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
        let (tx, mut rx) = request_queue::<u8>(DEFAULT_QUEUE_SIZE, DecodeLevel::nothing());
        assert_eq!(tx.try_send_with(|| 7), Ok(()));
        assert_eq!(rx.queue.try_recv(), Ok(7));
        assert_eq!(rx.queue.try_recv(), Err(TryRecvError::Empty));
    }

    // catches a queue size passed to Tokio unclamped, which panics above its maximum
    #[test]
    fn the_largest_queue_size_is_clamped() {
        let _queue = request_queue::<u8>(NonZeroUsize::MAX, DecodeLevel::nothing());
    }

    // catches a send without the shutdown check: the task hasn't closed its queue yet
    #[tokio::test]
    async fn send_after_shutdown_fails_without_queuing() {
        watchdog(async {
            let (tx, mut rx) = request_queue::<u8>(DEFAULT_QUEUE_SIZE, DecodeLevel::nothing());
            tx.control().shutdown();
            assert_eq!(tx.send(1).await, Err(Shutdown::default()));
            assert_eq!(
                rx.queue.try_recv(),
                Err(tokio::sync::mpsc::error::TryRecvError::Empty)
            );
        })
        .await;
    }

    // catches treating one dropped clone as shutdown
    #[tokio::test]
    async fn dropping_one_sender_leaves_the_others_working() {
        watchdog(async {
            let (tx, mut rx) = request_queue::<u8>(DEFAULT_QUEUE_SIZE, DecodeLevel::nothing());
            let clone = tx.clone();
            drop(tx);
            clone.send(1).await.unwrap();
            assert_eq!(rx.queue.recv().await, Some(1));
            drop(clone);
            assert_eq!(rx.queue.recv().await, None);
        })
        .await;
    }

    // catches a drain that doesn't close the queue: the blocked sender would get a slot
    #[tokio::test]
    async fn drain_releases_a_sender_blocked_on_a_full_queue() {
        watchdog(async {
            let (tx, rx) = request_queue::<u8>(DEFAULT_QUEUE_SIZE, DecodeLevel::nothing());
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
            let (tx, rx) = request_queue::<tokio::sync::oneshot::Sender<()>>(
                DEFAULT_QUEUE_SIZE,
                DecodeLevel::nothing(),
            );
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
            let (tx, rx) = request_queue::<Reply>(DEFAULT_QUEUE_SIZE, DecodeLevel::nothing());
            let permit = tx.inner.reserve().await.unwrap();
            drop(rx);
            let (reply, caller) = tokio::sync::oneshot::channel();
            permit.send(reply);
            assert_eq!(tx.reply(caller).await, Err(Shutdown::default()));
        })
        .await;
    }

    // The task answers, then its queue closes, so when the caller waits both the answer and the
    // close are ready. The caller must get the answer.
    #[tokio::test]
    async fn reply_sent_before_the_queue_closed_is_returned() {
        watchdog(async {
            let (tx, mut rx) = request_queue::<Reply>(DEFAULT_QUEUE_SIZE, DecodeLevel::nothing());
            let (reply, caller) = tokio::sync::oneshot::channel();
            tx.send(reply).await.unwrap();
            rx.queue.recv().await.unwrap().send(Ok(7)).unwrap();
            drop(rx);
            assert_eq!(tx.reply(caller).await, Ok(7));
        })
        .await;
    }

    // The task answers and closes its queue after the caller looked for the answer and before it
    // looks for the close, which `biased` puts second. Fails if `reply_or_closed` doesn't look for
    // the answer again once it sees the close.
    #[test]
    fn reply_sent_between_the_two_polls_is_returned() {
        let (reply, caller) = tokio::sync::oneshot::channel::<Result<u8, Shutdown>>();
        let closed = async { reply.send(Ok(7)).unwrap() };
        let result = poll_once(pin!(reply_or_closed(caller, closed)));
        assert_eq!(result, Poll::Ready(Ok(7)));
    }

    // The task drops a request unanswered and keeps running. Fails if `reply_or_closed` then waits
    // for the close.
    #[test]
    fn reply_fails_when_its_sender_is_dropped_and_the_queue_is_open() {
        let (reply, caller) = tokio::sync::oneshot::channel::<Result<u8, Shutdown>>();
        drop(reply);
        let result = poll_once(pin!(reply_or_closed(caller, pending())));
        assert_eq!(result, Poll::Ready(Err(Shutdown::default())));
    }
}
