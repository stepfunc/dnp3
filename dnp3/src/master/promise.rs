// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// A reply that's sent once, if anyone is waiting for it
///
/// An async caller waits on a oneshot receiver; the bindings pass a callback. A promise dropped
/// before it completes drops its completion uncalled.
pub(crate) struct Promise<T> {
    completion: Option<Completion<T>>,
}

enum Completion<T> {
    OneShot(tokio::sync::oneshot::Sender<T>),
    #[cfg_attr(
        not(feature = "ffi"),
        expect(
            dead_code,
            reason = "only the FFI bridge completes requests through a callback"
        )
    )]
    Callback(Box<dyn FnOnce(T) + Send + Sync>),
}

impl<T> Promise<T> {
    pub(crate) fn null() -> Self {
        Self { completion: None }
    }

    pub(crate) fn one_shot() -> (Self, tokio::sync::oneshot::Receiver<T>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let promise = Self {
            completion: Some(Completion::OneShot(tx)),
        };
        (promise, rx)
    }

    pub(crate) fn complete(mut self, value: T) {
        if let Some(completion) = self.completion.take() {
            match completion {
                // the caller may have stopped waiting
                Completion::OneShot(tx) => drop(tx.send(value)),
                Completion::Callback(callback) => callback(value),
            }
        }
    }
}

impl<T: Send + 'static> Promise<T> {
    /// A promise that calls `callback` with the value
    #[cfg_attr(
        not(feature = "ffi"),
        expect(
            dead_code,
            reason = "only the FFI bridge completes requests through a callback"
        )
    )]
    pub(crate) fn callback(callback: impl FnOnce(T) + Send + Sync + 'static) -> Self {
        Self {
            completion: Some(Completion::Callback(Box::new(callback))),
        }
    }
}
