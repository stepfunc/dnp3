// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::master::completion::{Complete, Completions};

/// The completions of the Tokio master: a [`Promise`] for each result
pub(crate) struct PromiseFamily;

impl Completions for PromiseFamily {
    type Sink<T: 'static> = Promise<T>;
}

/// A reply that's sent once, if anyone is waiting for it
///
/// An async caller waits on a oneshot receiver; the bindings pass a callback. A promise dropped
/// before it completes drops its completion uncalled.
pub(crate) enum Promise<T> {
    OneShot(tokio::sync::oneshot::Sender<T>),
    #[cfg_attr(
        all(not(feature = "ffi"), not(test)),
        expect(
            dead_code,
            reason = "only the FFI bridge completes requests through a callback"
        )
    )]
    Callback(Box<dyn FnOnce(T) + Send + Sync>),
}

impl<T> Promise<T> {
    pub(crate) fn one_shot() -> (Self, tokio::sync::oneshot::Receiver<T>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        (Self::OneShot(tx), rx)
    }
}

impl<T: Send + 'static> Promise<T> {
    /// A promise that calls `callback` with the value
    #[cfg_attr(
        all(not(feature = "ffi"), not(test)),
        expect(
            dead_code,
            reason = "only the FFI bridge completes requests through a callback"
        )
    )]
    pub(crate) fn callback<F: FnOnce(T) + Send + Sync + 'static>(callback: F) -> Self {
        Self::Callback(Box::new(callback))
    }
}

impl<T> Complete<T> for Promise<T> {
    fn complete(self, value: T) {
        match self {
            // the caller may have stopped waiting
            Self::OneShot(tx) => drop(tx.send(value)),
            Self::Callback(callback) => callback(value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // catches a callback promise that completes without calling its callback
    #[test]
    fn completing_a_callback_promise_calls_it_with_the_value() {
        let (tx, rx) = std::sync::mpsc::channel();
        let promise = Promise::callback(move |value: u8| {
            tx.send(value).ok();
        });
        promise.complete(7);
        assert_eq!(rx.try_recv(), Ok(7));
    }

    // catches a drop that calls the callback, which would complete the request twice for the
    // bindings, whose callbacks report a failure themselves when dropped
    #[test]
    fn dropping_a_callback_promise_drops_the_callback_uncalled() {
        let (tx, rx) = std::sync::mpsc::channel::<u8>();
        let promise = Promise::callback(move |value: u8| {
            tx.send(value).ok();
        });
        drop(promise);
        assert_eq!(
            rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        );
    }

    // catches a drop that sends a value, which an async caller would take for the request's
    // result instead of seeing that the master dropped it
    #[test]
    fn dropping_a_one_shot_promise_closes_its_receiver() {
        let (promise, mut rx) = Promise::<u8>::one_shot();
        drop(promise);
        assert_eq!(
            rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        );
    }
}
