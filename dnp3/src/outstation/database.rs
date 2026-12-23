// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

#[doc(inline)]
pub use dnp3_core::outstation::database::{
    Add, AnalogDeadband, AnalogInputConfig, AnalogOutputStatusConfig, AttrDefError,
    AttrDefErrorKind, BinaryInputConfig, BinaryOutputStatusConfig, ClassZeroConfig, CounterConfig,
    Database, DatabaseAccess, DatabaseConfig, DoubleBitBinaryInputConfig,
    EventAnalogInputVariation, EventAnalogOutputStatusVariation, EventBinaryInputVariation,
    EventBinaryOutputStatusVariation, EventBufferConfig, EventClass, EventCounterVariation,
    EventDoubleBitBinaryInputVariation, EventFrozenCounterVariation, EventMode,
    FrozenCounterConfig, Get, InvalidDeadband, OctetStringConfig, Remove,
    StaticAnalogInputVariation, StaticAnalogOutputStatusVariation, StaticBinaryInputVariation,
    StaticBinaryOutputStatusVariation, StaticCounterVariation, StaticDoubleBitBinaryInputVariation,
    StaticFrozenCounterVariation, Update, UpdateFlags, UpdateFlagsType, UpdateInfo, UpdateOptions,
};

use std::sync::{Arc, Mutex};

/// An outstation's database, which its channel's task, the callbacks the task calls and the
/// application's handles share
///
/// A change made through it doesn't wake the task: a callback's needn't, since the task looks for
/// events before it next waits. An [`OutstationHandle`](crate::outstation::OutstationHandle) wakes it.
#[derive(Clone)]
pub(crate) struct SharedDatabase(Arc<Mutex<Database>>);

impl SharedDatabase {
    pub(crate) fn new(database: Database) -> Self {
        Self(Arc::new(Mutex::new(database)))
    }

    /// Run `func` with the database locked
    ///
    /// This is the only place the lock is taken
    #[expect(
        clippy::expect_used,
        reason = "the mutex is only poisoned by an earlier panic while it was held"
    )]
    pub(crate) fn transaction<F, R>(&self, func: F) -> R
    where
        F: FnOnce(&mut Database) -> R,
    {
        self.0
            .lock()
            .expect("database mutex poisoned")
            .with_database(func)
    }
}

impl DatabaseAccess for SharedDatabase {
    fn with_database<R>(&mut self, func: impl FnOnce(&mut Database) -> R) -> R {
        self.transaction(func)
    }
}
