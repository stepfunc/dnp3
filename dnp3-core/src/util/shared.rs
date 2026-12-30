// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// A value shared by its clones, which copy a reference to it.
///
/// `Arc` keeps what holds one `Send`, which `dnp3`'s multi-threaded runtime needs. It exists only on
/// targets with atomic pointer operations. Targets without them (`thumbv6m`, `riscv32imc`) are
/// single-core and have no threads, so `Rc` does the same job there, and what holds one is `!Send`.
#[cfg(target_has_atomic = "ptr")]
pub(crate) type Shared<T> = alloc::sync::Arc<T>;
#[cfg(not(target_has_atomic = "ptr"))]
pub(crate) type Shared<T> = alloc::rc::Rc<T>;
