// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// A reply that's sent once, if anyone is waiting for it
///
/// It holds the completion to call: a oneshot sender for an async caller, or a callback from the
/// bindings. A promise dropped before it completes drops its completion uncalled.
pub(crate) struct Promise<T> {
    completion: Option<Box<dyn FnOnce(T) + Send + Sync>>,
}

impl<T> Promise<T> {
    pub(crate) fn null() -> Self {
        Self { completion: None }
    }

    pub(crate) fn complete(mut self, value: T) {
        if let Some(completion) = self.completion.take() {
            completion(value);
        }
    }
}

impl<T: Send + 'static> Promise<T> {
    /// A promise that calls `completion` with the value
    pub(crate) fn new(completion: impl FnOnce(T) + Send + Sync + 'static) -> Self {
        Self {
            completion: Some(Box::new(completion)),
        }
    }

    pub(crate) fn one_shot() -> (Self, tokio::sync::oneshot::Receiver<T>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        // the caller may have stopped waiting
        let promise = Self::new(move |value| drop(tx.send(value)));
        (promise, rx)
    }
}
