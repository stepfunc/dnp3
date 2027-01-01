// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What the crate logs with: the `debug!`, `info!`, `warn!`, `error!` and `info_span!`
//! macros, in scope throughout the crate, the [`Span`] they go with, and [`in_span`], which makes a
//! call to an async function in a span.
//!
//! One module here defines the four log macros: `tracing` or `log` if that feature is enabled,
//! else `none`. Only `tracing` has spans, so it defines those too, and `no_span` defines them
//! for the other two. The rest of the crate logs the same way whatever receives it.

#[cfg(not(feature = "tracing"))]
pub(crate) use self::no_span::*;
#[cfg(feature = "tracing")]
pub(crate) use self::tracing::*;
#[cfg(all(feature = "tracing", feature = "log"))]
compile_error!("the `log` and `tracing` features of dnp3-core can't be enabled together");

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
