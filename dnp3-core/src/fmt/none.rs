// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! No logging: every log statement and span compiles to nothing.
//!
//! The macros still check what they're given, in a branch that never runs: a log statement's
//! arguments as `format_args!` checks them, and a span's field values as expressions. So a value
//! that is only logged doesn't become unused, and nothing is evaluated.

use core::future::Future;
use core::marker::PhantomData;

/// Whether anything is logged: work done only to log can be skipped when it isn't
pub(crate) const LOGS: bool = false;

/// Takes a format string and its arguments, as `format_args!` does
macro_rules! debug {
    ($($arg:tt)*) => {
        if false {
            let _: ::core::fmt::Arguments<'_> = ::core::format_args!($($arg)*);
        }
    };
}

/// Takes a format string and its arguments, as `format_args!` does
macro_rules! info {
    ($($arg:tt)*) => {
        if false {
            let _: ::core::fmt::Arguments<'_> = ::core::format_args!($($arg)*);
        }
    };
}

/// Takes a format string and its arguments, as `format_args!` does
macro_rules! warn {
    ($($arg:tt)*) => {
        if false {
            let _: ::core::fmt::Arguments<'_> = ::core::format_args!($($arg)*);
        }
    };
}

/// Takes a format string and its arguments, as `format_args!` does
macro_rules! error {
    ($($arg:tt)*) => {
        if false {
            let _: ::core::fmt::Arguments<'_> = ::core::format_args!($($arg)*);
        }
    };
}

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

/// Returned by [`Span::enter`]. It borrows the span, as the guard of `tracing` does.
pub(crate) struct Entered<'a>(PhantomData<&'a Span>);

impl Span {
    pub(crate) const fn none() -> Self {
        Self
    }

    pub(crate) fn enter(&self) -> Entered<'_> {
        Entered(PhantomData)
    }

    pub(crate) fn in_scope<F: FnOnce() -> T, T>(&self, f: F) -> T {
        f()
    }
}

/// Stands in for the `Instrument` of `tracing`
pub(crate) trait Instrument: Future + Sized {
    /// The future itself: there's no span to run it in
    fn instrument(self, _span: Span) -> Self {
        self
    }
}

impl<F: Future> Instrument for F {}
