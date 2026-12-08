// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! No-op stand-ins for the parts of `tracing` that dnp3-core uses, so it builds for targets without
//! compare-and-swap atomics. Every event and span compiles to nothing.

#![no_std]
use core::future::Future;
#[derive(Clone, Debug, Default)]
pub struct Span;
pub struct Entered;
impl Span {
    pub const fn none() -> Self {
        Span
    }
    pub fn enter(&self) -> Entered {
        Entered
    }
    pub fn in_scope<T>(&self, f: impl FnOnce() -> T) -> T {
        f()
    }
}
pub trait Instrument: Sized {
    fn instrument(self, _s: Span) -> Self {
        self
    }
}
impl<F: Future> Instrument for F {}
#[macro_export]
macro_rules! warn { ($($t:tt)*) => {{ if false { let _ = ::core::format_args!($($t)*); } }} }
#[macro_export]
macro_rules! error { ($($t:tt)*) => { $crate::warn!($($t)*) } }
#[macro_export]
macro_rules! info { ($($t:tt)*) => { $crate::warn!($($t)*) } }
#[macro_export]
macro_rules! debug { ($($t:tt)*) => { $crate::warn!($($t)*) } }
#[macro_export]
macro_rules! info_span {
    ($($t:tt)*) => {
        $crate::Span
    };
}
