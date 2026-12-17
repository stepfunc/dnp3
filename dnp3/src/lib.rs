// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

// the links of the crate docs below, to the examples and guide of the release the docs are built
// from
#![doc = concat!(
    "[examples]: https://github.com/stepfunc/dnp3/tree/",
    env!("CARGO_PKG_VERSION"),
    "/examples\n",
    "[guide]: https://docs.stepfunc.io/dnp3/",
    env!("CARGO_PKG_VERSION"),
    "/guide/\n\n",
)]
#![doc = include_str!("../README.md")]
//!
//! # Where to start
//!
//! - A master: [`MasterBuilder`](master::MasterBuilder) builds one on a TCP or TLS client or a
//!   serial port, and [`UdpMasterBuilder`](master::UdpMasterBuilder) one on UDP.
//!   [`tcp::MasterServer`] accepts the connections of outstations that connect to their master.
//! - An outstation: [`OutstationBuilder`](outstation::OutstationBuilder) builds a channel of one
//!   or more outstations on a TCP or TLS client, a serial port or UDP. [`tcp::Server`] accepts the
//!   connections of masters, over TCP or TLS, and routes each to a channel.
//! - The [examples] are a master, an outstation and a master server for every transport, and the
//!   [guide] explains the library's concepts and configuration.
//!
//! The types of [`app`], [`master`] and [`outstation`] that do no I/O are shared with
//! [`dnp3-core`](https://docs.rs/dnp3-core), the `no_std` sans-I/O core that this crate runs on
//! Tokio. Use it directly to run a master or outstation on a runtime or an I/O loop of your own.
// docs.rs builds the documentation with `docsrs` set, so it shows which items need a feature
#![cfg_attr(docsrs, feature(doc_cfg))]
// the items of dnp3-core that need its `std` feature are always here, since `dnp3` enables it
#![cfg_attr(docsrs, doc(auto_cfg(hide(feature, values("std")))))]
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

/// Current version of the library
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Application layer types shared by the master and outstation, and helpers for running them:
/// connection retry strategies and listeners
pub mod app;
/// Types used to control decoding in the log
pub mod decode;
/// Types specific to the link-layer
pub mod link;
/// Masters: their builders, configuration, callbacks and handles
///
/// [`MasterBuilder::new`](crate::master::MasterBuilder::new) returns a builder and the
/// [`MasterChannel`](crate::master::MasterChannel) that controls the master. Add associations and
/// their polls to the builder, then give it a transport to get a
/// [`MasterTask`](crate::master::MasterTask), and spawn the future its `run` returns. The channel
/// and the [`AssociationHandle`](crate::master::AssociationHandle) and
/// [`PollHandle`](crate::master::PollHandle) of each association and poll make requests while
/// the master runs.
pub mod master;
/// Outstations: their builders, configuration, callbacks, databases and handles
///
/// [`OutstationBuilder::new`](crate::outstation::OutstationBuilder::new) returns a builder and the
/// [`OutstationChannel`](crate::outstation::OutstationChannel) that controls the channel. Add each
/// outstation, with its configuration, database and application, to get its
/// [`OutstationHandle`](crate::outstation::OutstationHandle), then give the builder a transport
/// to get an [`OutstationTask`](crate::outstation::OutstationTask), or add it to a
/// [`tcp::Server`], and spawn the future its `run` returns. Each
/// outstation's handle updates its database.
pub mod outstation;
/// Entry points and types for serial
#[cfg(feature = "serial")]
#[cfg_attr(docsrs, doc(cfg(feature = "serial")))]
pub mod serial;
/// Entry points and types for TCP
pub mod tcp;
/// Entry points and types for UDP
pub mod udp;

/// Internal bridge for `dnp3-ffi`
#[cfg(feature = "ffi")]
#[doc(hidden)]
pub mod ffi;

pub(crate) mod phys;
pub(crate) mod session;
pub(crate) mod util;
