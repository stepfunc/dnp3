// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Fuzz targets for the sans-I/O cores of `dnp3-core`, run through its public API only
//!
//! Each target lives in a module of this crate, and a file in `fuzz_targets` hands it the
//! fuzzer's input. The harness speaks to a core in bytes: [`wire`] encodes the frames it sends
//! and checks the frames it gets back, independently of the core's own link and transport layers.

pub mod master;
pub mod outstation;
mod wire;
