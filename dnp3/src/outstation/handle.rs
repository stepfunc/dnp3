// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::sync::Arc;

use dnp3_core::outstation::ChannelConfig;
use tokio::sync::{watch, Notify};

use crate::app::{BufferSize, Period};
use crate::decode::DecodeLevel;
use crate::outstation::database::{Database, DatabaseAccess, SharedDatabase};
use crate::phys::DEFAULT_WRITE_TIMEOUT;
use crate::util::run_state::{run_state, RunControl, RunObserver};

/// Settings that the outstations of a channel share
///
/// Built with [`OutstationChannelConfig::default`] and consuming setters.
#[derive(Copy, Clone, Debug)]
pub struct OutstationChannelConfig {
    pub(crate) channel: ChannelConfig,
    pub(crate) decode_level: DecodeLevel,
    pub(crate) write_timeout: Period,
}

impl Default for OutstationChannelConfig {
    fn default() -> Self {
        Self {
            channel: ChannelConfig::default(),
            decode_level: DecodeLevel::nothing(),
            write_timeout: DEFAULT_WRITE_TIMEOUT,
        }
    }
}

impl OutstationChannelConfig {
    /// Size of the buffer for received requests (default: [`BufferSize::default`])
    #[must_use]
    pub fn rx_buffer_size(self, value: BufferSize) -> Self {
        Self {
            channel: self.channel.rx_buffer_size(value),
            ..self
        }
    }

    /// Period without any message from the master before the channel sends REQUEST_LINK_STATUS;
    /// `None` disables keep-alives (default: 60 seconds)
    ///
    /// The first outstation added to the channel sends it.
    #[must_use]
    pub fn keep_alive(self, value: Option<Period>) -> Self {
        Self {
            channel: self.channel.keep_alive(value),
            ..self
        }
    }

    /// Initial decode level (default: [`DecodeLevel::nothing`])
    #[must_use]
    pub fn decode_level(self, value: DecodeLevel) -> Self {
        Self {
            decode_level: value,
            ..self
        }
    }

    /// How long the channel waits for one write to complete (default: 30 seconds)
    ///
    /// A write that takes longer fails and ends the session, as any I/O error does.
    #[must_use]
    pub fn write_timeout(self, value: Period) -> Self {
        Self {
            write_timeout: value,
            ..self
        }
    }
}

/// Controls the task of an outstation channel: whether it communicates, and what it logs
///
/// Clones control the same task. The task runs until it's shut down, or until every clone and
/// every [`OutstationHandle`] of the channel has been dropped.
#[derive(Clone)]
pub struct OutstationChannel {
    control: RunControl,
    level: watch::Sender<DecodeLevel>,
    /// wakes the task to take the level, or to look for events in a changed database
    changes: Arc<Notify>,
}

/// What the task of a channel observes of its handles
pub(crate) struct ChannelObserver {
    pub(crate) run: RunObserver,
    level: watch::Receiver<DecodeLevel>,
    /// notified when a decode level is set, and when a database of the channel changes through a
    /// handle
    pub(crate) changes: Arc<Notify>,
}

impl ChannelObserver {
    /// The decode level last set, if one was set since the last call that returned one
    pub(crate) fn take_level(&mut self) -> Option<DecodeLevel> {
        // an error means that every handle is gone, which shuts the channel down
        let set = self.level.has_changed().unwrap_or(false);
        set.then(|| *self.level.borrow_and_update())
    }
}

impl std::fmt::Debug for OutstationChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutstationChannel").finish_non_exhaustive()
    }
}

impl OutstationChannel {
    /// Create a channel and what its task observes of it
    pub(crate) fn create() -> (Self, ChannelObserver) {
        let (control, run) = run_state();
        // the first value is never read: the task starts with the level of its configuration, and
        // takes only a level set later
        let (level, level_set) = watch::channel(DecodeLevel::nothing());
        let changes = Arc::new(Notify::new());
        let observer = ChannelObserver {
            run,
            level: level_set,
            changes: changes.clone(),
        };
        let channel = Self {
            control,
            level,
            changes,
        };
        (channel, observer)
    }

    /// Set the decode level of the channel
    ///
    /// It replaces the level the channel was configured with, and takes effect once the channel
    /// finishes what it's doing. The call doesn't wait for that, and has no effect
    /// once the channel has stopped.
    pub fn set_decode_level(&self, decode_level: DecodeLevel) {
        self.level.send_replace(decode_level);
        self.changes.notify_one();
    }

    /// Enable communications
    ///
    /// A channel starts disabled. Once enabled, it connects, opens its port or socket, or serves
    /// the connections its server accepts for it, until it's disabled or shut down. The call
    /// doesn't wait for the task.
    pub fn enable(&self) {
        self.control.enable();
    }

    /// Disable communications
    ///
    /// The channel closes its connection, or stops connecting, and waits to be enabled again. A
    /// channel on a TCP server closes the connections it's handed while disabled. The call doesn't
    /// wait for the task.
    pub fn disable(&self) {
        self.control.disable();
    }

    /// Shut down the channel's task
    ///
    /// Changes made with [`OutstationHandle::transaction`] are no longer sent. Shutdown is final:
    /// the channel's other methods have no effect afterwards. The call doesn't wait for the task.
    ///
    /// A channel added to a TCP server stops while the server keeps running, and the server
    /// closes later connections for it.
    pub fn shutdown(&self) {
        self.control.shutdown();
    }

    /// An observer of the channel's run state, for a wait that isn't its task's
    pub(crate) fn observer(&self) -> RunObserver {
        self.control.observer()
    }
}

/// Handle to one outstation of a channel: its database
///
/// Clones share the database. A handle keeps its channel's task running, as the
/// [`OutstationChannel`] does, so an application that keeps one stops the channel with
/// [`OutstationChannel::shutdown`].
#[derive(Clone)]
pub struct OutstationHandle {
    database: SharedDatabase,
    /// woken after a change, and kept running while the handle lives
    channel: OutstationChannel,
}

impl std::fmt::Debug for OutstationHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutstationHandle").finish_non_exhaustive()
    }
}

impl OutstationHandle {
    /// The handle of the outstation whose database is `database`, on `channel`
    pub(crate) fn new(database: SharedDatabase, channel: OutstationChannel) -> Self {
        Self { database, channel }
    }

    /// Apply a set of changes to the outstation's database as a transaction
    ///
    /// `func` runs with the database locked, and the channel's task waits for it meanwhile.
    pub fn transaction<F, R>(&self, func: F) -> R
    where
        F: FnOnce(&mut Database) -> R,
    {
        let ret = self.database.transaction(func);
        self.channel.changes.notify_one();
        ret
    }
}

/// Like [`OutstationHandle::transaction`]: the channel's task is told the database changed
impl DatabaseAccess for OutstationHandle {
    fn with_database<R>(&mut self, func: impl FnOnce(&mut Database) -> R) -> R {
        self.transaction(func)
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::Poll;

    use super::*;
    use crate::outstation::database::{DatabaseConfig, EventBufferConfig};
    use crate::util::test_support::poll_once;

    // catches the handle's `DatabaseAccess` not waking the channel's task, so an update through a
    // helper on the handle would sit unreported
    #[test]
    fn a_change_through_the_handles_database_access_wakes_the_task() {
        let (channel, observer) = OutstationChannel::create();
        let database = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(5)));
        let mut handle = OutstationHandle::new(SharedDatabase::new(database), channel);

        handle.with_database(|_| {});
        let wake = pin!(observer.changes.notified());
        assert!(matches!(poll_once(wake), Poll::Ready(())));
    }
}
