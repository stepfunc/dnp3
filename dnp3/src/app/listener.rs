// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::pin::Pin;

/// Told each new state of a client's connection, a serial port or a server's connection
///
/// Implement [`update`](Self::update) as an `async fn`:
///
/// ```
/// use dnp3::app::Listener;
/// use dnp3::tcp::ClientState;
///
/// struct PrintState;
///
/// impl Listener<ClientState> for PrintState {
///     async fn update(&mut self, state: ClientState) {
///         println!("client state: {state:?}");
///     }
/// }
/// ```
pub trait Listener<T>: Send {
    /// The state is now `value`
    ///
    /// The channel's task waits for this to complete, so an update that never does stalls the
    /// channel, even once it's asked to shut down.
    fn update(&mut self, value: T) -> impl Future<Output = ()> + Send;
}

/// Listener that does nothing
#[derive(Copy, Clone, Debug)]
pub struct NullListener;

impl<T: Send> Listener<T> for NullListener {
    async fn update(&mut self, _value: T) {}
}

/// A [`Listener`] behind a pointer, so the types that hold one don't name its type
pub(crate) trait BoxedListener<T>: Send {
    /// See [`Listener::update`]
    fn update_boxed(&mut self, value: T) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

impl<T: 'static, L: Listener<T>> BoxedListener<T> for L {
    fn update_boxed(&mut self, value: T) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.update(value))
    }
}
