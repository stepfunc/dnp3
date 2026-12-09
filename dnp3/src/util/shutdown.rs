// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A sticky shutdown signal: requested explicitly, or by dropping every requesting half. The
//! servers' accept loops stop on one; a channel has a run state instead.

/// Create a linked requesting half and observing half
pub(crate) fn shutdown_signal() -> (ShutdownSignal, ShutdownListener) {
    let (tx, rx) = tokio::sync::watch::channel(false);
    (ShutdownSignal { inner: tx }, ShutdownListener { inner: rx })
}

/// The requesting half. Shutdown is requested by [`ShutdownSignal::shutdown`], or when every
/// clone has been dropped.
#[derive(Clone)]
pub(crate) struct ShutdownSignal {
    inner: tokio::sync::watch::Sender<bool>,
}

impl ShutdownSignal {
    /// Request shutdown. Calling it again does nothing.
    pub(crate) fn shutdown(&self) {
        // plain `send` loses the value when no listener exists, and `send_replace` would wake
        // listeners again on every call
        self.inner.send_if_modified(|requested| {
            let changed = !*requested;
            *requested = true;
            changed
        });
    }
}

/// The observing half, which doesn't keep the signal alive
pub(crate) struct ShutdownListener {
    inner: tokio::sync::watch::Receiver<bool>,
}

impl ShutdownListener {
    /// Wait until shutdown is requested, or every requesting half is dropped
    pub(crate) async fn wait(&mut self) {
        // `Err` means every requesting half is gone, which also means stop. `changed()` would
        // wait past a value it has already seen.
        drop(self.inner.wait_for(|requested| *requested).await);
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;

    use super::*;
    use crate::util::test_support::{poll_once, watchdog};

    // catches a wait built on `changed()`, which never returns for a value it has already seen
    #[tokio::test]
    async fn wait_returns_again_for_a_shutdown_it_has_already_seen() {
        watchdog(async {
            let (signal, mut listener) = shutdown_signal();
            signal.shutdown();
            listener.wait().await;
            listener.wait().await;
        })
        .await;
    }

    // catches a wait that only a requested value ends, and treating one dropped clone as shutdown
    #[tokio::test]
    async fn dropping_every_requesting_half_is_shutdown() {
        watchdog(async {
            let (signal, mut listener) = shutdown_signal();
            let clone = signal.clone();
            drop(signal);
            assert!(poll_once(pin!(listener.wait())).is_pending());
            drop(clone);
            listener.wait().await;
        })
        .await;
    }
}
