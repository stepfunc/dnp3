// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

// The README's links suit the repository. In rustdoc these definitions come first, so they take
// the place of the README's: the guide in these docs, and the examples as the published crate has
// them, in the release the docs are built from
#![doc = concat!(
    "[driver]: crate::driver\n",
    "[blocking-outstation]: https://docs.rs/crate/dnp3-core/",
    env!("CARGO_PKG_VERSION"),
    "/source/examples/blocking_outstation.rs\n",
    "[blocking-master]: https://docs.rs/crate/dnp3-core/",
    env!("CARGO_PKG_VERSION"),
    "/source/examples/blocking_master.rs\n\n",
)]
#![doc = include_str!("../README.md")]
//!
//! # Where to start
//!
//! - [`driver`] is the guide to running a master or outstation on your own I/O. It also holds
//!   what the I/O loop works with: the [`Action`](driver::Action) a poll returns and its tokens,
//!   the time a loop passes in as a [`Now`](driver::Now), and the
//!   [`EndReason`](driver::EndReason) of a session.
//! - [`master`] has the [`Master`](master::Master) and its [`Session`](master::Session), the
//!   callbacks of an association ([`MasterApplication`](master::MasterApplication) and
//!   [`ReadHandler`](master::ReadHandler)), the requests a session takes, and how their results
//!   reach whoever made them ([`Completions`](master::Completions)).
//! - [`outstation`] has the [`Outstation`](outstation::Outstation) and its
//!   [`Session`](outstation::Session), its callbacks
//!   ([`OutstationApplication`](outstation::OutstationApplication)), and the
//!   [`database`](outstation::database) of points and events it reports.
//! - [`app`] has what both roles share at the application layer: measurements, controls,
//!   variations, timeouts and retry strategies.
//! - [`link`] has link-layer addresses, and how the link layer treats malformed frames.
//! - [`decode`] sets how much of what is sent and received is logged.
#![cfg_attr(not(test), no_std)]
// docs.rs builds the documentation with `docsrs` set, so it shows which items need a feature
#![cfg_attr(docsrs, feature(doc_cfg))]
// the asserts that panic (listed in clippy.toml) are denied outside of test builds, and check
// results in them
#![cfg_attr(not(test), deny(clippy::disallowed_macros))]
#![cfg_attr(
    test,
    expect(clippy::disallowed_macros, reason = "tests check results with asserts")
)]
// keep library functions short and shallow, at the limits clippy.toml sets; tests are exempt
#![cfg_attr(not(test), deny(clippy::too_many_lines, clippy::excessive_nesting))]
#![cfg_attr(
    test,
    expect(
        clippy::excessive_nesting,
        reason = "tests are exempt from the nesting limit"
    )
)]
// deny explicit panic constructs, indexing, unchecked arithmetic, as conversions and the std
// methods and types that can panic (listed in clippy.toml); clippy.toml allows unwrap, expect,
// panic and indexing in test code, and test modules that need arithmetic say so
#![deny(
    clippy::unwrap_used,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    clippy::panic_in_result_fn,
    clippy::unwrap_in_result,
    clippy::string_slice,
    clippy::exit,
    clippy::mem_forget,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::dbg_macro,
    clippy::infinite_loop,
    clippy::needless_continue,
    clippy::large_futures,
    clippy::large_stack_arrays,
    clippy::iter_over_hash_type,
    clippy::float_cmp,
    clippy::lossy_float_literal,
    clippy::assertions_on_result_states,
    clippy::let_underscore_untyped,
    clippy::let_underscore_future,
    let_underscore_drop,
    clippy::allow_attributes,
    clippy::allow_attributes_without_reason,
    missing_debug_implementations
)]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

#[cfg(test)]
#[macro_use]
extern crate assert_matches;

// first, so that its logging macros are in scope in every module declared after it
#[macro_use]
mod fmt;

/// Current version of the library
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Application layer types shared by the master and outstation: measurements, controls,
/// variations, timeouts and retry strategies
pub mod app;
/// Types used to control decoding in the log
pub mod decode;
pub mod driver;
/// Types specific to the link-layer
pub mod link;
/// The master: its setup, the core, its sessions, and the callbacks of its associations
///
/// Add associations and their polls to a [`MasterSetup`](crate::master::MasterSetup), build the
/// [`Master`](crate::master::Master) from it with [`Master::stream`](crate::master::Master::stream)
/// or [`Master::udp`](crate::master::Master::udp), and when a connection is up, begin a
/// [`Session`](crate::master::Session) with
/// [`Master::begin_session`](crate::master::Master::begin_session) and poll it. The
/// [`driver`] module is the guide to that loop.
pub mod master;
/// The outstation: its setup, the core, its sessions, its callbacks and its database
///
/// Add each outstation of a channel, with its configuration, database and application, to an
/// [`OutstationSetup`](crate::outstation::OutstationSetup), build the channel's
/// [`Outstation`](crate::outstation::Outstation) from it with
/// [`Outstation::new`](crate::outstation::Outstation::new), and when a connection is up, begin a
/// [`Session`](crate::outstation::Session) with
/// [`Outstation::begin_session`](crate::outstation::Outstation::begin_session) and poll it. The
/// [`driver`] module is the guide to that loop.
pub mod outstation;

pub(crate) mod transport;
pub(crate) mod util;

#[cfg(all(test, dnp3_no_panic))]
mod no_panic_check;
