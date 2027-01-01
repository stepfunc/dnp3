// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Links the application parsers, the master's extraction, the transport assembler, the link
//! frame reader (its read space and the checked count of bytes read into it, with any count),
//! the link layer's header processing, the identification of a link from its first header, and
//! the receive step that joins them, as both roles' receive sides run it, into the test binary with
//! input the compiler can't know. The receive step's diagnostics go to a closure that hands them to
//! `black_box`, so `tracing` isn't checked.
//!
//! The functions marked `no_panic` in these harnesses are the entry points, and everything they
//! call is checked with them, for every input: the link fails if the optimizer can't remove every
//! path to a panic from one of them. Nothing else in the crate is marked. A generic function is
//! checked only for the types the entry points use it with.
//!
//! Built by the `no-panic` CI job with `--cfg dnp3_no_panic`, in release with LTO and one
//! codegen unit, which the optimizer needs to see through calls into other crates. The
//! [`encode`] module does the same for the encoders, [`queue`] for the bounded queue,
//! [`respond`] for the outstation's selection and writing of responses, [`control`] for its
//! echo of controls, and, in a build without logging, `responses` for what a master makes of the
//! responses to its requests. The sessions of a master and of an outstation are checked from outside
//! the crate, by `tests/no_panic_master.rs` and `tests/no_panic_outstation.rs`, which share the
//! modules that draw values from the input (`times` is only theirs). [`format_rfc3339`] checks the
//! RFC 3339 UTC timestamp formatter for any `u64` millisecond count.
//!
//! The job links through `.github/scripts/no-panic-check.sh`, which then lists the binary's tests
//! and compares them with its own list of these harnesses, so a harness added or renamed here goes
//! in that list too. It also links the canary in `tests/no_panic_canary.rs`, which must fail, so
//! that a check that has stopped detecting panics doesn't pass.
//!
//! [`format_rfc3339`]: rfc3339::format_rfc3339

// the check sees a panic path by its unwinding, so a binary built to abort would link one
#[cfg(not(panic = "unwind"))]
compile_error!("the no-panic check requires panic unwinding");

use crate::{app, driver, master, outstation};
use input::{Source, input};

mod attributes;
mod control;
mod database;
mod encode;
mod files;
mod input;
mod parsers;
mod queue;
mod reader;
mod requests;
mod respond;
mod rfc3339;
// a logger's callsites can panic as far as the check can tell
#[cfg(not(any(feature = "tracing", feature = "log")))]
mod responses;
