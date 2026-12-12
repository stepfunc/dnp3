// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use dnp3_core::outstation::ChannelConfig;

use crate::app::{BufferSize, Period, Shutdown, Timeout};
use crate::decode::DecodeLevel;
use crate::outstation::database::{Database, DatabaseAccess, DatabaseHandle};
use crate::phys::DEFAULT_WRITE_TIMEOUT;
use crate::util::channel::{request_queue, RequestReceiver, RequestSender, DEFAULT_QUEUE_SIZE};
use crate::util::run_state::RunObserver;

/// Settings of an outstation channel, which its outstations share: the receive buffer and the
/// keep-alive, and those of the task that runs it
///
/// Built with [`OutstationChannelConfig::default`] and consuming setters.
#[derive(Copy, Clone, Debug)]
pub struct OutstationChannelConfig {
    pub(crate) channel: ChannelConfig,
    pub(crate) decode_level: DecodeLevel,
    pub(crate) write_timeout: Timeout,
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
    /// Size of the buffer for received requests, i.e. the transport reassembly buffer
    /// (default: [`BufferSize::default`])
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
    /// The first outstation added to the channel sends it, from its address, once that outstation
    /// has no response or confirm wait in progress, ahead of its next unsolicited response.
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
    /// A write takes this long only when the master has stopped reading, or a serial line has
    /// stalled. It then fails, which ends the session as any I/O failure does, and the channel
    /// retries as it does after one.
    #[must_use]
    pub fn write_timeout(self, value: Timeout) -> Self {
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
    /// the queue carries the decode levels set through the channel
    sender: RequestSender<DecodeLevel>,
}

impl std::fmt::Debug for OutstationChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutstationChannel").finish_non_exhaustive()
    }
}

impl OutstationChannel {
    /// Create a channel and the queue its task receives from
    pub(crate) fn create() -> (Self, RequestReceiver<DecodeLevel>) {
        let (sender, receiver) = request_queue(DEFAULT_QUEUE_SIZE);
        (Self { sender }, receiver)
    }

    /// Set the decode level of the channel
    pub async fn set_decode_level(&self, decode_level: DecodeLevel) -> Result<(), Shutdown> {
        self.sender.send(decode_level).await
    }

    /// Enable communications
    ///
    /// A channel starts disabled. Once enabled, its task connects, opens its port or socket,
    /// or serves the connections its server accepts for it, until it's disabled or shut down.
    /// The call returns without waiting for the task, and does nothing if the channel is
    /// enabled already or was shut down.
    pub fn enable(&self) {
        self.sender.control().enable();
    }

    /// Disable communications
    ///
    /// Ends whatever the channel is doing when this is called: a session, a connection attempt,
    /// or the wait before the next one. The task observes it at its next wait, after any
    /// application callback that is running, and closes the connection. It then waits to be
    /// enabled, so `disable()` followed by `enable()` always ends the session, while `enable()`
    /// followed by `disable()` before the task has seen either starts nothing. A channel on a
    /// TCP server closes the connections it's handed while disabled.
    ///
    /// The call returns without waiting for the task, and does nothing if the channel is
    /// disabled already or was shut down.
    pub fn disable(&self) {
        self.sender.control().disable();
    }

    /// Shut down the channel's task
    ///
    /// The task observes the request at its next wait: for its request queue, a timer, or the
    /// physical layer. A callback in progress completes first, and a request from the master that
    /// overlaps this call can still be answered. Later calls that send to the task fail with
    /// [`Shutdown`]; [`OutstationHandle::transaction`] still updates a database, but nothing
    /// transmits the change. Shutdown is final: [`OutstationChannel::enable`] and
    /// [`OutstationChannel::disable`] do nothing afterwards. Calling it again, or after the task
    /// has ended, does nothing.
    ///
    /// For a channel not added to a server, dropping every clone of the channel and every
    /// [`OutstationHandle`] of its outstations has the same effect. A Rust caller that holds a
    /// pending `set_decode_level` future which has already been given a slot in the queue, and
    /// neither polls nor drops it, delays the task's exit until it does.
    ///
    /// This covers protocol shutdown only. When the Tokio runtime itself shuts down, it drops the
    /// task at its next yield, including inside a user callback that is awaiting.
    ///
    /// A channel added to a TCP server stops while the server keeps running, and the server
    /// closes later connections for it.
    pub fn shutdown(&self) {
        self.sender.control().shutdown();
    }

    pub(crate) fn is_shutdown(&self) -> bool {
        self.sender.control().is_shutdown()
    }

    /// An observer of the channel's run state, for a wait that isn't its task's
    pub(crate) fn observer(&self) -> RunObserver {
        self.sender.control().observer()
    }
}

/// Handle to one outstation of a channel: its database
///
/// Clones share the database. A handle keeps its channel's task running, as the channel does:
/// the task runs until [`OutstationChannel::shutdown`], or until every handle of every outstation
/// on the channel, and the channel itself, has been dropped. So an application that keeps an
/// `OutstationHandle` stops the channel only with `shutdown`.
#[derive(Clone)]
pub struct OutstationHandle {
    database: DatabaseHandle,
    /// keeps the channel's task running while the handle lives
    _channel: OutstationChannel,
}

impl std::fmt::Debug for OutstationHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutstationHandle").finish_non_exhaustive()
    }
}

impl OutstationHandle {
    /// The handle of the outstation whose database is `database`, on `channel`
    pub(crate) fn new(database: DatabaseHandle, channel: OutstationChannel) -> Self {
        Self {
            database,
            _channel: channel,
        }
    }

    /// Lock the outstation's database and apply a set of changes as a transaction, then tell the
    /// channel's task, which reports any events the changes created
    ///
    /// `func` runs with the database locked, so it must not wait for space in the channel's
    /// request queue, as [`OutstationChannel::set_decode_level`] can: if the queue is full while
    /// the task waits for the lock, that wait never ends. [`OutstationChannel::enable`],
    /// [`OutstationChannel::disable`] and [`OutstationChannel::shutdown`] never wait.
    pub fn transaction<F, R>(&self, func: F) -> R
    where
        F: FnOnce(&mut Database) -> R,
    {
        self.database.transaction(func)
    }
}

/// Like [`OutstationHandle::transaction`]: the channel's task is told the database changed
impl DatabaseAccess for OutstationHandle {
    fn with_database<R>(&mut self, func: impl FnOnce(&mut Database) -> R) -> R {
        self.database.with_database(func)
    }
}
