// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::*;

use crate::app::parse::options::ParseOptions;
use crate::link::EndpointAddress;
use crate::master::error::TaskError;
use crate::master::{FileReader, ReadHandler};

/// Protocol settings of a master: its address, buffer sizes and parsing options
#[derive(Copy, Clone, Debug)]
pub struct MasterConfig {
    pub(crate) master_address: EndpointAddress,
    pub(crate) tx_buffer_size: BufferSize,
    pub(crate) rx_buffer_size: BufferSize<2048>,
    pub(crate) parse_zero_length_strings: bool,
}

impl MasterConfig {
    /// Create a configuration for the master at `master_address`, with default buffer sizes and
    /// parsing options
    pub fn new(master_address: EndpointAddress) -> Self {
        Self {
            master_address,
            tx_buffer_size: BufferSize::default(),
            rx_buffer_size: BufferSize::default(),
            parse_zero_length_strings: false,
        }
    }

    /// Size of the buffer requests are written to (default: 2048)
    #[must_use]
    pub fn tx_buffer_size(self, value: BufferSize) -> Self {
        Self {
            tx_buffer_size: value,
            ..self
        }
    }

    /// Size of the buffer responses are assembled in (default: 2048)
    ///
    /// A master must accept fragments of 2048 bytes, so [`BufferSize::saturating`] raises a smaller
    /// size to 2048.
    #[must_use]
    pub fn rx_buffer_size(self, value: BufferSize<2048>) -> Self {
        Self {
            rx_buffer_size: value,
            ..self
        }
    }

    /// Parse empty octet strings encoded as g110v0 or g111v0 (default: false)
    ///
    /// Some legacy devices send empty strings this way, which the specification doesn't permit.
    /// Leave it off unless a device needs it.
    #[must_use]
    pub fn parse_zero_length_strings(self, value: bool) -> Self {
        Self {
            parse_zero_length_strings: value,
            ..self
        }
    }

    pub(crate) fn parse_options(&self) -> ParseOptions {
        ParseOptions {
            parse_zero_length_strings: self.parse_zero_length_strings,
        }
    }
}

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
    /// The task's success doesn't mean the transfer succeeded: the [`FileReader`] is told how the
    /// transfer ended.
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

    /// Called when a task successfully completes, with the sequence number of the response's last
    /// fragment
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

#[cfg(test)]
mod tests {
    use super::*;

    // catches a setter that ignores its argument, or a master receive buffer that takes the
    // 249-byte minimum of the other buffers
    #[test]
    fn rx_buffer_size_below_2048_is_2048() {
        let config =
            MasterConfig::new(EndpointAddress::raw(1)).rx_buffer_size(BufferSize::saturating(4096));
        assert_eq!(config.rx_buffer_size.value(), 4096);

        let config = config.rx_buffer_size(BufferSize::saturating(2047));
        assert_eq!(config.rx_buffer_size.value(), 2048);
    }
}
