// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Internal bridge for `dnp3-ffi`. Not part of the public Rust API and exempt from semver.
//!
//! Everything only the bindings need lives here, behind the one `ffi` feature gate in `lib.rs`.
//! Don't add `#[cfg(feature = "ffi")]` items elsewhere in the crate: this module is inside the
//! crate, so it reaches `pub(crate)` constructors and fields, and the public types stay free of
//! FFI-only methods. The one exception: crate-private code only this module uses expects
//! `dead_code` with `cfg_attr(not(feature = "ffi"), ...)`.

pub use master::*;
pub use outstation::*;
pub use tcp::*;
#[cfg(feature = "tls")]
pub use tls::*;

mod master;
mod outstation;
pub mod requests;
mod tcp;
#[cfg(feature = "tls")]
mod tls;
