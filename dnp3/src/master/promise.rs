// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use dnp3_core::master::{Complete, Completions, TaskError};

/// The completions of the Tokio master: a [`Promise`] for each result
pub(crate) struct PromiseFamily;

impl Completions for PromiseFamily {
    type Sink<T: 'static> = Promise<T>;
    type ReadSink<R> = Promise<Result<Box<R>, TaskError>>;
}

/// A reply that's sent once, if anyone is waiting for it
///
/// An async caller waits on a oneshot receiver; the bindings pass a callback. A promise dropped
/// before it completes drops its completion uncalled, so the bindings' callback guards itself.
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
