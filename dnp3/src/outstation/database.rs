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
    EventDoubleBitBinaryInputVariation, EventFrozenAnalogInputVariation,
    EventFrozenCounterVariation, EventMode, FrozenCounterConfig, Get, InvalidDeadband,
    OctetStringConfig, Remove, StaticAnalogInputVariation, StaticAnalogOutputStatusVariation,
    StaticBinaryInputVariation, StaticBinaryOutputStatusVariation, StaticCounterVariation,
    StaticDoubleBitBinaryInputVariation, StaticFrozenAnalogInputVariation,
    StaticFrozenCounterVariation, Update, UpdateFlags, UpdateFlagsType, UpdateInfo, UpdateOptions,
};

use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

/// The shared access to an outstation's database: a change made through it tells the channel's
/// task, which then looks for events to report
#[derive(Clone)]
pub(crate) struct DatabaseHandle {
    database: SilentDatabase,
    /// what every database of the channel notifies, which the channel's task waits on
    notify: Arc<Notify>,
}

impl DatabaseHandle {
    /// Lock the database and apply `func` to it as a transaction, then tell the channel's task
    pub(crate) fn transaction<F, R>(&self, func: F) -> R
    where
        F: FnMut(&mut Database) -> R,
    {
        let ret = self.with_database_silent(func);
        self.notify.notify_one();
        ret
    }

    /// Run `func` with the database locked, without notifying the channel's task of a change
    pub(crate) fn with_database_silent<F, R>(&self, func: F) -> R
    where
        F: FnOnce(&mut Database) -> R,
    {
        self.database.lock(func)
    }

    /// A handle to `database`, which it shares from now on with the outstation's session, whose
    /// changes notify `notify`
    pub(crate) fn with_notify(database: Database, notify: Arc<Notify>) -> Self {
        Self {
            database: SilentDatabase(Arc::new(Mutex::new(database))),
            notify,
        }
    }

    /// The session's access to the database, which doesn't notify
    pub(crate) fn silent(&self) -> SilentDatabase {
        self.database.clone()
    }
}

/// Like [`DatabaseHandle::transaction`]: the channel's task is told the database changed
impl DatabaseAccess for DatabaseHandle {
    fn with_database<R>(&mut self, func: impl FnOnce(&mut Database) -> R) -> R {
        let ret = self.with_database_silent(func);
        self.notify.notify_one();
        ret
    }
}

/// The shared database, without the notification of its changes: the channel task's access and
/// that of the callbacks it calls, so the task's own accesses never wake it, and it looks for
/// changes after every callback anyway
#[derive(Clone)]
pub(crate) struct SilentDatabase(Arc<Mutex<Database>>);

impl SilentDatabase {
    /// Run `func` with the database locked
    ///
    /// This is the only place the lock is taken
    #[expect(
        clippy::expect_used,
        reason = "the mutex is only poisoned by an earlier panic while it was held"
    )]
    fn lock<F, R>(&self, func: F) -> R
    where
        F: FnOnce(&mut Database) -> R,
    {
        self.0
            .lock()
            .expect("database mutex poisoned")
            .with_database(func)
    }
}

impl DatabaseAccess for SilentDatabase {
    fn with_database<R>(&mut self, func: impl FnOnce(&mut Database) -> R) -> R {
        self.lock(func)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_database_does_not_notify_unsolicited_waiters() {
        use std::pin::pin;
        use std::task::Poll;

        use crate::util::test_support::poll_once;

        let changes = Arc::new(Notify::new());
        let handle = DatabaseHandle::with_notify(
            Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(5))),
            changes.clone(),
        );
        let mut wait = pin!(changes.notified());
        assert!(matches!(poll_once(wait.as_mut()), Poll::Pending));

        // Non-notifying `with_database` must NOT wake the waiter.
        handle.with_database_silent(|_| {});
        assert!(matches!(poll_once(wait.as_mut()), Poll::Pending));

        // Public `DatabaseHandle::transaction` DOES wake the waiter.
        handle.transaction(|_| {});
        assert!(matches!(poll_once(wait.as_mut()), Poll::Ready(())));
    }

    // catches the session's own access, which it also lends to callbacks, waking the session, or
    // the handle's `DatabaseAccess` not waking it, so an update through a helper on the handle
    // would sit unreported
    #[test]
    fn only_the_handles_database_access_notifies_unsolicited_waiters() {
        use std::pin::pin;
        use std::task::Poll;

        use crate::util::test_support::poll_once;

        let changes = Arc::new(Notify::new());
        let mut handle = DatabaseHandle::with_notify(
            Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(5))),
            changes.clone(),
        );
        let mut database = handle.silent();
        let mut wait = pin!(changes.notified());
        assert!(matches!(poll_once(wait.as_mut()), Poll::Pending));

        database.with_database(|_| {});
        assert!(matches!(poll_once(wait.as_mut()), Poll::Pending));

        DatabaseAccess::with_database(&mut handle, |_| {});
        assert!(matches!(poll_once(wait.as_mut()), Poll::Ready(())));
    }
}
