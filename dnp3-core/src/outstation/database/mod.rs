// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub use class::*;
pub use config::*;
pub use database_config::*;
pub use db::*;
#[cfg(feature = "device-attributes")]
pub use details::attrs::error::*;
#[cfg(feature = "double-bit-inputs")]
pub use double_bit::*;
#[cfg(feature = "frozen-counters")]
pub use frozen_counter::*;
pub(crate) use response_info::*;
pub use update::*;
pub use variations::*;

/// the assignments of an ASSIGN_CLASS request
pub(crate) mod assign;
mod class;
mod config;
mod database_config;
mod db;
/// the database internals, which the outstation and the no-panic harness use
pub(crate) mod details;
#[cfg(feature = "double-bit-inputs")]
mod double_bit;
#[cfg(test)]
mod family_tests;
#[cfg(test)]
mod fragment_tests;
#[cfg(feature = "frozen-counters")]
mod frozen_counter;
#[cfg(test)]
mod membership_tests;
/// read headers
pub(crate) mod read;
#[cfg(test)]
mod read_header_tests;
mod response_info;
#[cfg(test)]
mod tests;
mod update;
/// the variation lists tests use as inputs, generated from the codegen model
#[cfg(test)]
pub(crate) mod variation_lists;
/// the static and event variation enums, generated from the codegen model
mod variations;
