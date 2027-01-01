// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Logging through the `tracing` crate: its spans, and macros that pass their arguments on to
//! its macros unchanged

pub(crate) use ::tracing::Span;
#[cfg(not(feature = "blocking"))]
use ::tracing::{Instrument, instrument::Instrumented};

macro_rules! debug {
    ($($arg:tt)*) => {
        ::tracing::debug!($($arg)*)
    };
}

macro_rules! info {
    ($($arg:tt)*) => {
        ::tracing::info!($($arg)*)
    };
}

macro_rules! warn {
    ($($arg:tt)*) => {
        ::tracing::warn!($($arg)*)
    };
}

macro_rules! error {
    ($($arg:tt)*) => {
        ::tracing::error!($($arg)*)
    };
}

macro_rules! info_span {
    ($($arg:tt)*) => {
        ::tracing::info_span!($($arg)*)
    };
}

/// Run the future a call returns in the span, which is entered whenever the future is polled
#[cfg(not(feature = "blocking"))]
pub(crate) fn in_span<T: Future, F: FnOnce() -> T>(span: Span, call: F) -> Instrumented<T> {
    call().instrument(span)
}

/// Make a call in the span
#[cfg(feature = "blocking")]
pub(crate) fn in_span<T, F: FnOnce() -> T>(span: Span, call: F) -> T {
    span.in_scope(call)
}
