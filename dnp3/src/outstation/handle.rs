// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::Shutdown;
use crate::decode::DecodeLevel;
use crate::outstation::database::{Database, DatabaseHandle};
use crate::util::channel::{request_queue, RequestReceiver, RequestSender, DEFAULT_QUEUE_SIZE};
use crate::util::run_state::RunObserver;

/// Handle used to control a running outstation task
#[derive(Clone)]
pub struct OutstationHandle {
    database: DatabaseHandle,
    /// the queue carries the decode levels set through the handle
    sender: RequestSender<DecodeLevel>,
}

impl std::fmt::Debug for OutstationHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutstationHandle").finish_non_exhaustive()
    }
}

impl OutstationHandle {
    /// Create a handle and the queue its task receives from
    pub(crate) fn create(database: DatabaseHandle) -> (Self, RequestReceiver<DecodeLevel>) {
        let (sender, receiver) = request_queue(DEFAULT_QUEUE_SIZE);
        (Self { database, sender }, receiver)
    }

    /// Get a handle to the associated database
    pub fn get_database_handle(&self) -> DatabaseHandle {
        self.database.clone()
    }

    /// Acquire a mutex on the underlying database and apply a set of changes as a transaction
    ///
    /// `func` runs with the database locked, so it must not wait for space in the outstation's
    /// request queue, as [`OutstationHandle::set_decode_level`] can: if the queue is full while
    /// the outstation waits for the lock, that wait never ends. [`OutstationHandle::enable`],
    /// [`OutstationHandle::disable`] and [`OutstationHandle::shutdown`] never wait.
    pub fn transaction<F, R>(&self, func: F) -> R
    where
        F: FnMut(&mut Database) -> R,
    {
        self.database.transaction(func)
    }

    /// Set the decode level of the outstation
    pub async fn set_decode_level(&self, decode_level: DecodeLevel) -> Result<(), Shutdown> {
        self.sender.send(decode_level).await
    }

    /// Enable communications
    ///
    /// An outstation starts disabled. Once enabled, its task connects, opens its port or socket,
    /// or serves the connections its server accepts for it, until it's disabled or shut down.
    /// The call returns without waiting for the task, and does nothing if the outstation is
    /// enabled already or was shut down.
    pub fn enable(&self) {
        self.sender.control().enable();
    }

    /// Disable communications
    ///
    /// Ends whatever the outstation is doing when this is called: a session, a connection
    /// attempt, or the wait before the next one. The task observes it at its next wait, after
    /// any application callback that is running, and closes the connection. It then waits to be
    /// enabled, so `disable()` followed by `enable()` always ends the session, while `enable()`
    /// followed by `disable()` before the task has seen either starts nothing. An outstation on
    /// a TCP server closes the connections it's handed while disabled.
    ///
    /// The call returns without waiting for the task, and does nothing if the outstation is
    /// disabled already or was shut down.
    pub fn disable(&self) {
        self.sender.control().disable();
    }

    /// Shut down the outstation task
    ///
    /// The task observes the request at its next wait: for its request queue, a timer, or the
    /// physical layer. A callback in progress completes first, and a request from the master that
    /// overlaps this call can still be answered. Later calls that send to the task fail with
    /// [`Shutdown`]; [`OutstationHandle::transaction`] still updates the database, but nothing
    /// transmits the change. Shutdown is final: [`OutstationHandle::enable`] and
    /// [`OutstationHandle::disable`] do nothing afterwards. Calling it again, or after the task
    /// has ended, does nothing.
    ///
    /// For an outstation not added to a server, dropping every clone of the handle has the same
    /// effect. A Rust caller that holds a pending `set_decode_level` future which has already
    /// been given a slot in the queue, and neither polls nor drops it, delays the task's exit
    /// until it does.
    ///
    /// This covers protocol shutdown only. When the Tokio runtime itself shuts down, it drops the
    /// task at its next yield, including inside a user callback that is awaiting.
    ///
    /// An outstation added to a TCP server stops while the server keeps running, and the server
    /// closes later connections for it.
    pub fn shutdown(&self) {
        self.sender.control().shutdown();
    }

    pub(crate) fn is_shutdown(&self) -> bool {
        self.sender.control().is_shutdown()
    }

    /// An observer of the outstation's run state, for a wait that isn't its task's
    pub(crate) fn observer(&self) -> RunObserver {
        self.sender.control().observer()
    }
}
