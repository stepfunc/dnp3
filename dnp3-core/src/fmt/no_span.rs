// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! No spans: what stands in for the spans of `tracing` when the crate logs another way, or not
//! at all. A span holds nothing and entering it does nothing.
//!
//! `info_span!` still checks its field values as expressions, in a branch that never runs. So a
//! value that is only a span's field doesn't become unused, and nothing is evaluated.

/// Takes a name and fields as `"key" = value`, where the value may have the `?` or `%` sigil of
/// `tracing`, and returns a [`Span`]
macro_rules! info_span {
    ($name:literal $(, $key:literal = $(?)? $(%)? $value:expr)* $(,)?) => {{
        if false {
            $( _ = &$value; )*
        }
        $crate::fmt::Span::none()
    }};
}

/// Stands in for the span of `tracing`, which the other ways to log don't have: it holds
/// nothing, and entering it does nothing
#[derive(Clone, Debug)]
pub(crate) struct Span;

impl Span {
    pub(crate) const fn none() -> Self {
        Self
    }

    pub(crate) fn in_scope<F: FnOnce() -> T, T>(&self, f: F) -> T {
        f()
    }
}

/// Make a call to an async function, awaiting it unless the build is blocking: there's no span to
/// run it in
macro_rules! in_span {
    ($span:expr, $call:expr) => {{
        let _: $crate::fmt::Span = $span;
        finish!($call)
    }};
}

#[cfg(not(feature = "blocking"))]
macro_rules! finish {
    ($call:expr) => {
        $call.await
    };
}

#[cfg(feature = "blocking")]
macro_rules! finish {
    ($call:expr) => {
        $call
    };
}
