// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! No logging: every log statement compiles to nothing.
//!
//! The macros still check their arguments as `format_args!` does, in a branch that never runs.
//! So a value that is only logged doesn't become unused, and nothing is evaluated.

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
