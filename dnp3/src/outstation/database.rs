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

use dnp3_core::outstation::database::DatabaseOwner;
use tokio::sync::Notify;

/// Handle type that can be used to perform transactions on an underlying database
#[derive(Clone)]
pub struct DatabaseHandle {
    database: SilentDatabase,
    notify: Arc<Notify>,
}

impl std::fmt::Debug for DatabaseHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseHandle").finish_non_exhaustive()
    }
}

impl DatabaseHandle {
    /// Acquire a mutex on the underlying database and apply a set of changes as a transaction
    ///
    /// `func` runs with the database locked, so it must not wait for space in the outstation's
    /// request queue, as [`OutstationHandle::enable`](crate::outstation::OutstationHandle::enable), [`OutstationHandle::disable`](crate::outstation::OutstationHandle::disable) and
    /// [`OutstationHandle::set_decode_level`](crate::outstation::OutstationHandle::set_decode_level) can: if the queue is full while the outstation waits
    /// for the lock, that wait never ends. [`OutstationHandle::shutdown`](crate::outstation::OutstationHandle::shutdown) never waits.
    pub fn transaction<F, R>(&self, func: F) -> R
    where
        F: FnMut(&mut Database) -> R,
    {
        let ret = self.with_database_silent(func);
        self.notify.notify_one();
        ret
    }

    /// Run `func` with the database locked, without notifying the outstation task of a change
    pub(crate) fn with_database_silent<F, R>(&self, func: F) -> R
    where
        F: FnOnce(&mut Database) -> R,
    {
        self.database.lock(func)
    }

    /// Share the database of `owner`
    pub(crate) fn from_owner(owner: DatabaseOwner) -> Self {
        Self {
            database: SilentDatabase(Arc::new(Mutex::new(owner))),
            notify: Arc::new(Notify::new()),
        }
    }

    /// The handle's parts: the session's access to the database, which doesn't notify, and the
    /// notification of the changes made through a handle, which the session's driver waits on
    pub(crate) fn split(self) -> (SilentDatabase, Arc<Notify>) {
        (self.database, self.notify)
    }
}

/// Like [`DatabaseHandle::transaction`]: the outstation is told the database changed
impl DatabaseAccess for DatabaseHandle {
    fn with_database<R>(&mut self, func: impl FnOnce(&mut Database) -> R) -> R {
        let ret = self.with_database_silent(func);
        self.notify.notify_one();
        ret
    }
}

/// The shared database, without the notification of its changes: the session's access and that
/// of the callbacks it calls, so the session's own accesses never wake it, and the session looks
/// for changes after every callback anyway
#[derive(Clone)]
pub(crate) struct SilentDatabase(Arc<Mutex<DatabaseOwner>>);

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

        let handle = DatabaseHandle::from_owner(DatabaseOwner::new(DatabaseConfig::new(
            EventBufferConfig::all_types(5),
        )));
        let (_, changes) = handle.clone().split();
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

        let mut handle = DatabaseHandle::from_owner(DatabaseOwner::new(DatabaseConfig::new(
            EventBufferConfig::all_types(5),
        )));
        let (mut database, changes) = handle.clone().split();
        let mut wait = pin!(changes.notified());
        assert!(matches!(poll_once(wait.as_mut()), Poll::Pending));

        database.with_database(|_| {});
        assert!(matches!(poll_once(wait.as_mut()), Poll::Pending));

        DatabaseAccess::with_database(&mut handle, |_| {});
        assert!(matches!(poll_once(wait.as_mut()), Poll::Ready(())));
    }
}
