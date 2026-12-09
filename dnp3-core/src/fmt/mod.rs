// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What the crate logs with: the `debug!`, `info!`, `warn!`, `error!` and `info_span!`
//! macros, in scope throughout the crate, and the [`Span`] and [`Instrument`] they go with.
//!
//! One module here defines the four log macros: `tracing` if that feature is enabled, else `log`
//! if that one is, else `none`. Only `tracing` has spans, so it defines those too, and `no_span`
//! defines them for the other two. The rest of the crate logs the same way whatever receives it.
//!
//! Enabling both features isn't an error, since Cargo enables for a crate every feature that
//! any of its dependents asks for: `tracing` is then what the crate logs with.

#[cfg(not(feature = "tracing"))]
pub(crate) use self::no_span::*;
#[cfg(feature = "tracing")]
pub(crate) use self::tracing::*;
// with both features enabled nothing uses the `log` crate, which Cargo otherwise warns of
#[cfg(all(feature = "tracing", feature = "log"))]
use ::log as _;

#[cfg(all(feature = "log", not(feature = "tracing")))]
#[macro_use]
mod log;
#[cfg(not(feature = "tracing"))]
#[macro_use]
mod no_span;
#[cfg(not(any(feature = "tracing", feature = "log")))]
#[macro_use]
mod none;
#[cfg(feature = "tracing")]
#[macro_use]
mod tracing;
