// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Logging through the `log` crate: macros that pass their arguments on to its macros unchanged.
//! It has no spans, so what a span's fields would say isn't logged.

macro_rules! debug {
    ($($arg:tt)*) => {
        ::log::debug!($($arg)*)
    };
}

macro_rules! info {
    ($($arg:tt)*) => {
        ::log::info!($($arg)*)
    };
}

macro_rules! warn {
    ($($arg:tt)*) => {
        ::log::warn!($($arg)*)
    };
}

macro_rules! error {
    ($($arg:tt)*) => {
        ::log::error!($($arg)*)
    };
}
