// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What the crate logs with: the `debug!`, `info!`, `warn!`, `error!` and `info_span!`
//! macros, in scope throughout the crate, the [`Span`] and [`Instrument`] they go with, and
//! [`LOGS`], which says whether anything is logged.
//!
//! Each logging feature has a module here that defines all of them, and `none` defines them
//! when no logging feature is enabled, so the rest of the crate logs the same way whatever
//! receives it.

#[cfg(not(feature = "tracing"))]
pub(crate) use self::none::*;
#[cfg(feature = "tracing")]
pub(crate) use self::tracing::*;

#[cfg(not(feature = "tracing"))]
#[macro_use]
mod none;
#[cfg(feature = "tracing")]
#[macro_use]
mod tracing;
