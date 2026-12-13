// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The spans the outstation runs its callbacks in, which a test sees only with `tracing` and
//! `std`, under a subscriber that tracks them

#[cfg(all(feature = "std", feature = "tracing"))]
use tracing::Dispatch;

/// Run `test` with a subscriber that tracks spans as this thread's default, so the spans the
/// outstation creates in it are real and [`current_span`] names the one entered
#[cfg(all(feature = "std", feature = "tracing"))]
pub(crate) fn tracking_spans<T, F: FnOnce() -> T>(test: F) -> T {
    let tracking = Dispatch::new(tracing_subscriber::registry());
    // While only one subscriber is registered, tracing caches whether a span or log is enabled
    // from the default of the thread that reaches it first: for a test running alongside, which
    // has none, it caches "never", and the span stays disabled here too. With a second one
    // registered, it asks every registered subscriber
    let _second = Dispatch::new(tracing_subscriber::registry());
    tracing::dispatcher::with_default(&tracking, test)
}

/// The name of the span entered on this thread, if a subscriber tracks spans
#[cfg(feature = "tracing")]
pub(crate) fn current_span() -> Option<&'static str> {
    tracing::Span::current()
        .metadata()
        .map(|metadata| metadata.name())
}

/// Without `tracing` the outstation has no spans
#[cfg(not(feature = "tracing"))]
pub(crate) fn current_span() -> Option<&'static str> {
    None
}
