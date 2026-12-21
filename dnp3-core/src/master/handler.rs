// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::*;

use crate::master::error::TaskError;
use crate::master::{FileReader, ReadHandler};

/// Task types reported to the `on_task_` methods of [`MasterApplication`]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskType {
    /// User-defined read request
    UserRead,
    /// Periodic poll task
    PeriodicPoll,
    /// Startup integrity scan
    StartupIntegrity,
    /// Automatic event scan caused by the event class IIN bits (IIN1.1 - IIN1.3) indicating that events are available
    AutoEventScan,
    /// Command request
    ///
    /// For `DIRECT_OPERATE_NO_ACK`, success means only that the request was written.
    Command,
    /// Clear `RESTART` IIN bit
    ClearRestartBit,
    /// Enable unsolicited startup request
    EnableUnsolicited,
    /// Disable unsolicited startup request
    DisableUnsolicited,
    /// Time synchronisation task
    TimeSync,
    /// Cold or warm restart task
    Restart,
    /// Write dead-bands
    WriteDeadBands,
    /// A request with the given function code, such as a WRITE or a freeze, whose response
    /// carries no objects
    GenericEmptyResponse(FunctionCode),
    /// Read a file or directory from the outstation
    ///
    /// Task success doesn't mean the transfer succeeded.
    FileRead,
    /// Send username/password and get back an auth key
    FileAuth,
    /// Open a file on the outstation
    FileOpen,
    /// Write a file block
    FileWriteBlock,
    /// Close a file on the outstation
    FileClose,
    /// Get information about a file
    GetFileInfo,
}

/// The callbacks of one association: its measurements, the time it synchronizes outstations to,
/// and the progress of its tasks
///
/// The [`ReadHandler`] methods receive the measurements of the association's polls, scans,
/// unsolicited responses and reads, except those of a read made with a reader of its own, which go
/// to its [`Self::RequestReader`].
///
/// Every association of a master has an application of the same type. To give associations
/// different behavior, use an enum or a type with per-association settings. Name [`NoReader`] for
/// a reader the application doesn't use:
///
/// ```
/// use dnp3_core::master::{MasterApplication, NoReader, ReadHandler};
///
/// struct Meter;
///
/// impl ReadHandler for Meter {}
///
/// impl MasterApplication for Meter {
///     type RequestReader = NoReader;
///     type FileReader = NoReader;
/// }
/// ```
///
/// Its synchronous methods must return promptly, and must not wait for another request on the
/// same master.
///
/// The `on_` methods report the progress of the association's tasks, for statistics or health
/// monitoring. The master doesn't rely on them.
///
/// [`NoReader`]: crate::master::NoReader
#[expect(
    unused_variables,
    reason = "the default implementations ignore their arguments"
)]
pub trait MasterApplication: ReadHandler {
    /// The reader of a read made with a reader of its own
    type RequestReader: ReadHandler;

    /// The reader of a file read
    type FileReader: FileReader;

    /// The time to synchronize the outstation to, given the system time when the master needs it
    ///
    /// `clock_time` is the system time, or `None` if it can't be represented as a timestamp. The
    /// default returns it unchanged. Returning `None` fails the time synchronization.
    fn current_time(&self, clock_time: Option<Timestamp>) -> Option<Timestamp> {
        clock_time
    }

    /// Called when a new task is started, with the sequence number of its first request
    fn on_task_start(&mut self, task_type: TaskType, function: FunctionCode, seq: Sequence) {}

    /// Called when a task successfully completes, with the sequence number of its last response
    /// fragment, or of its request if no response is expected
    ///
    /// For [`TaskType::FileRead`], this doesn't mean that the transfer succeeded.
    fn on_task_success(&mut self, task_type: TaskType, function: FunctionCode, seq: Sequence) {}

    /// Called when a task fails
    fn on_task_fail(&mut self, task_type: TaskType, error: TaskError) {}

    /// Called when an unsolicited response is processed, or when it duplicates the last one
    /// processed (`is_duplicate`)
    ///
    /// For a response that isn't a duplicate, it's called after the response's measurements.
    fn on_unsolicited_response(&mut self, is_duplicate: bool, seq: Sequence) {}
}
