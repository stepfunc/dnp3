// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The spans the outstation runs its callbacks in, which a test sees only with `tracing` and
//! `std`, under a subscriber that tracks them

#[cfg(all(feature = "std", feature = "tracing"))]
use std::cell::Cell;

#[cfg(all(feature = "std", feature = "tracing"))]
use tracing::span::Id;
#[cfg(all(feature = "std", feature = "tracing"))]
use tracing::{Dispatch, Subscriber};
#[cfg(all(feature = "std", feature = "tracing"))]
use tracing_subscriber::filter::LevelFilter;
#[cfg(all(feature = "std", feature = "tracing"))]
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

/// Where a callback runs: the span entered last, and how many spans are entered on the thread
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct InSpan {
    pub(crate) name: &'static str,
    pub(crate) entered: usize,
}

#[cfg(all(feature = "std", feature = "tracing"))]
std::thread_local! {
    /// how many spans are entered on this thread, under the subscriber of [`tracking_spans`]
    static ENTERED: Cell<usize> = const { Cell::new(0) };
}

/// Counts the spans entered on each thread
#[cfg(all(feature = "std", feature = "tracing"))]
struct CountEntered;

#[cfg(all(feature = "std", feature = "tracing"))]
impl<S: Subscriber> Layer<S> for CountEntered {
    fn on_enter(&self, _id: &Id, _ctx: Context<'_, S>) {
        ENTERED.with(|entered| entered.set(entered.get().saturating_add(1)));
    }

    fn on_exit(&self, _id: &Id, _ctx: Context<'_, S>) {
        ENTERED.with(|entered| entered.set(entered.get().saturating_sub(1)));
    }
}

/// Run `test` with a subscriber that tracks spans as this thread's default, so the spans the
/// outstation creates in it are real and [`current_span`] tells where a callback runs
#[cfg(all(feature = "std", feature = "tracing"))]
pub(crate) fn tracking_spans<T, F: FnOnce() -> T>(test: F) -> T {
    // While only one subscriber is registered, tracing caches whether a span or log is enabled
    // from the default of the thread that reaches it first: for a test running alongside, which
    // has none, it caches "never", and the span stays disabled here too. A subscriber that
    // enables nothing, registered first, keeps tracing's level off, so no other thread reaches a
    // span or log until the second is registered. From then on tracing asks both
    let _off = Dispatch::new(tracing_subscriber::registry().with(LevelFilter::OFF));
    let tracking = Dispatch::new(tracing_subscriber::registry().with(CountEntered));
    tracing::dispatcher::with_default(&tracking, test)
}

/// Where the code running on this thread is, if a subscriber tracks spans
#[cfg(all(feature = "std", feature = "tracing"))]
pub(crate) fn current_span() -> Option<InSpan> {
    let name = tracing::Span::current().metadata()?.name();
    Some(InSpan {
        name,
        entered: ENTERED.with(Cell::get),
    })
}

/// Without `tracing` and `std`, a test doesn't track spans
#[cfg(not(all(feature = "std", feature = "tracing")))]
pub(crate) fn current_span() -> Option<InSpan> {
    None
}
