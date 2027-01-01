// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::{AttrTooLong, AttrWriteError};
use crate::app::control::{CommandStatus, ControlCode};
use crate::app::request::file;
use crate::app::response::parse::{ParseErrorCause, SingleHeaderError};
use crate::app::{FreezeInterval, FunctionCode};
use crate::app::{Iin, ObjectParseError, Shutdown, Variation};
use crate::link::EndpointAddress;
use crate::link::error::{LinkFault, ParseError};
use crate::master::association::NoAssociation;
use crate::master::poll::PollId;
use crate::util::end::{EndReason, IoFault};

/// Errors that can occur when adding an association
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AssociationError(pub(crate) AssociationErrorDetail);

/// What kind of [`AssociationError`] occurred
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AssociationErrorKind {
    /// The master has shut down
    Shutdown,
    /// The master already has an association with the address
    DuplicateAddress,
}

impl AssociationError {
    /// What kind of error this is
    pub fn kind(&self) -> AssociationErrorKind {
        match self.0 {
            AssociationErrorDetail::Shutdown => AssociationErrorKind::Shutdown,
            AssociationErrorDetail::DuplicateAddress(_) => AssociationErrorKind::DuplicateAddress,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AssociationErrorDetail {
    /// Master task has shutdown
    #[error("operation failed b/c the master has been shutdown")]
    Shutdown,
    /// Specified address is already in use
    #[error("master already contains association with outstation address: {0}")]
    DuplicateAddress(EndpointAddress),
}

/// Errors that can occur when encoding a master request
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum BadEncoding {
    /// Attribute could not be encoded
    #[error("Bad attribute encoding: {0}")]
    Attribute(AttrTooLong),
    /// Variation that can't be written as an attribute value: 0 doesn't exist, 254 is the request
    /// for all attributes and 255 is the list of attribute variations, which only an outstation
    /// sends
    #[error(
        "Bad attribute encoding: Variation {0} can not be written as a device attribute value (0, 254 and 255 are reserved)"
    )]
    AttributeVariation(u8),
    /// Control code whose fields encode to a byte that parses back to a different control code
    #[error("Control code does not encode to the same value: {0}")]
    ControlCode(ControlCode),
    /// Command status that encodes to a byte that parses back to a different status
    #[error("Command status does not encode to the same value: {0:?}")]
    CommandStatus(CommandStatus),
    /// Variation that names no object, such as group 0 variation 0, which a READ can't request
    #[error("{0} is not a defined object variation")]
    UndefinedVariation(Variation),
    /// Function code whose response isn't empty, sent by a request that expects an empty one
    #[error("the response to {0:?} isn't empty")]
    EmptyResponseFunction(FunctionCode),
    /// Freeze interval whose time and interval decode as another one, as a zero time or interval
    /// selects another variant: `PeriodicallyFreezeRelative(0)` would be sent as a freeze once
    /// immediately
    #[error("{0:?} encodes as another freeze interval")]
    AliasedFreezeInterval(FreezeInterval),
    /// Count, length or offset too large for its field, such as a dead-band count past an 8-bit
    /// index
    #[error("a count, length or offset is too large for its field")]
    FieldOverflow,
}

/// Errors that can occur while executing a master task
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct TaskError(pub(crate) TaskErrorDetail);

/// What kind of [`TaskError`] occurred
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TaskErrorKind {
    /// Too many user requests are queued
    TooManyRequests,
    /// The channel had no connection (or open serial port) for the request: it was disabled,
    /// connecting, or waiting to retry
    ///
    /// A request that a disable interrupts also fails with this. The outstation may have executed
    /// that request.
    NoConnection,
    /// The connection (or serial port) failed or was lost before the request completed
    ///
    /// The outstation may have executed the request.
    Io,
    /// The bytes received weren't a valid link-layer frame, which closed the connection before the
    /// request completed
    ///
    /// The outstation may have executed the request.
    BadFrame,
    /// The objects of the response use an encoding the master doesn't support
    UnsupportedResponse,
    /// The response is malformed or doesn't match the request
    BadResponse,
    /// The objects of the response use a qualifier that isn't valid for their type, or that the
    /// master doesn't support for it
    UnsupportedOrBadResponse,
    /// No response was received within the timeout
    ResponseTimeout,
    /// The request doesn't fit in the transmit buffer
    WriteError,
    /// The association was removed, or doesn't exist
    AssociationRemoved,
    /// The master has shut down, or its session was dropped
    Shutdown,
    /// The request's data can't be encoded
    BadEncoding,
    /// The outstation rejected the request with IIN2 error bits
    IinError,
    /// The master had no system time to synchronize the outstation with
    SystemTimeNotAvailable,
    /// The read handler ended the read by returning
    /// [`ReadAction::Abort`](crate::master::ReadAction::Abort)
    ReadAborted,
    /// The outstation answered, but the operation didn't succeed, such as a command or file request
    /// it refused with a status, or a time synchronization that couldn't be completed
    OperationFailed,
    /// An internal error occurred in the library itself
    ///
    /// This should never happen, but is reported in case it ever does.
    Internal,
}

impl TaskError {
    /// What kind of error this is
    pub fn kind(&self) -> TaskErrorKind {
        self.0.kind()
    }
}

impl TaskErrorDetail {
    /// What kind of task error this is
    pub(crate) fn kind(self) -> TaskErrorKind {
        match self {
            Self::TooManyRequests => TaskErrorKind::TooManyRequests,
            Self::Link(fault) => match fault.kind {
                ParseError::BadFrame(_) => TaskErrorKind::BadFrame,
                ParseError::BadLogic(_) => TaskErrorKind::Internal,
            },
            Self::Io(_) | Self::Disconnected => TaskErrorKind::Io,
            Self::NoConnection | Self::Disabled => TaskErrorKind::NoConnection,
            Self::MalformedResponse(err) => match err.cause() {
                ParseErrorCause::Unsupported => TaskErrorKind::UnsupportedResponse,
                ParseErrorCause::Invalid => TaskErrorKind::BadResponse,
                ParseErrorCause::UnsupportedOrInvalid => TaskErrorKind::UnsupportedOrBadResponse,
            },
            Self::MalformedHeader
            | Self::UnexpectedResponseHeaders
            | Self::NonFinWithoutCon
            | Self::UnexpectedFir
            | Self::MultiFragmentResponse => TaskErrorKind::BadResponse,
            Self::ResponseTimeout => TaskErrorKind::ResponseTimeout,
            Self::WriteError => TaskErrorKind::WriteError,
            Self::NoSuchAssociation(_) => TaskErrorKind::AssociationRemoved,
            Self::Shutdown => TaskErrorKind::Shutdown,
            Self::BadEncoding(_) => TaskErrorKind::BadEncoding,
            Self::RejectedByIin2(_) => TaskErrorKind::IinError,
            Self::SystemTimeNotAvailable => TaskErrorKind::SystemTimeNotAvailable,
            Self::ReadAborted => TaskErrorKind::ReadAborted,
            Self::OperationFailed => TaskErrorKind::OperationFailed,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TaskErrorDetail {
    /// There are too many user requests queued
    #[error("the number of queued user requests has reached the configured limit")]
    TooManyRequests,
    /// The link layer failed
    #[error("link-layer or I/O error: {0}")]
    Link(LinkFault),
    /// The underlying channel failed or closed
    #[error("link-layer or I/O error: {0}")]
    Io(IoFault),
    /// The connection was lost, without an I/O error to say why
    #[error("the connection was lost")]
    Disconnected,
    /// A fragment from the outstation had a malformed application header or wasn't a valid
    /// response
    #[error("malformed response")]
    MalformedHeader,
    /// Outstation returned IIN.2 bit(s) indicating failure
    #[error("Rejected by IIN2: {}", .0.iin2)]
    RejectedByIin2(Iin),
    /// The objects in a response to the task's request could not be parsed, either because they
    /// are malformed or because they use an encoding the parser doesn't support
    #[error("{}: {}", response_content(.0.cause()), .0)]
    MalformedResponse(ObjectParseError),
    /// The response contains unexpected or invalid headers or data that don't match the request
    #[error("response contains headers that don't match the request")]
    UnexpectedResponseHeaders,
    /// The outstation answered, but the operation didn't succeed
    #[error("the operation failed")]
    OperationFailed,
    /// Non-final response not requesting confirmation
    #[error("outstation responses with FIN == 0 must request confirmation")]
    NonFinWithoutCon,
    /// Received FIR bit after already receiving FIR
    #[error("received FIR bit after already receiving FIR bit")]
    UnexpectedFir,
    /// Received a multi-fragmented response when expecting FIR/FIN
    #[error("received unexpected multi-fragment response")]
    MultiFragmentResponse,
    /// The response timed-out
    #[error("no response received within timeout")]
    ResponseTimeout,
    /// Insufficient buffer space to serialize the request
    #[error("unable to serialize the task's request (insufficient buffer space)")]
    WriteError,
    /// Request data could not be encoded
    #[error("Encoding error: {0}")]
    BadEncoding(BadEncoding),
    /// The requested association does not exist (not configured)
    #[error("no association with address: {0}")]
    NoSuchAssociation(EndpointAddress),
    /// There is no connection
    #[error("no connection")]
    NoConnection,
    /// The master was disabled or shutdown
    #[error("the master was shutdown while executing the task")]
    Shutdown,
    /// The master was disabled
    #[error("the master was disabled while executing the task")]
    Disabled,
    /// The master had no system time to synchronize the outstation with, because
    /// [`MasterApplication::current_time`](crate::master::MasterApplication::current_time)
    /// didn't provide one
    #[error("system time not available")]
    SystemTimeNotAvailable,
    /// The read handler ended the read
    #[error("the read handler aborted the read")]
    ReadAborted,
}

/// How a [`TaskErrorDetail::MalformedResponse`] describes the response, by the parse error's cause
fn response_content(cause: ParseErrorCause) -> &'static str {
    match cause {
        ParseErrorCause::Unsupported => "unsupported response content",
        ParseErrorCause::Invalid => "malformed response",
        ParseErrorCause::UnsupportedOrInvalid => "unsupported or invalid response content",
    }
}

/// Errors that can occur when adding/modifying polls
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct PollError(pub(crate) PollErrorDetail);

/// What kind of [`PollError`] occurred
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PollErrorKind {
    /// The master has shut down
    Shutdown,
    /// The master has no association with the address
    NoSuchAssociation,
    /// The association has no poll with the id: it was removed, or belongs to another association
    NoSuchPoll,
}

impl PollError {
    /// What kind of error this is
    pub fn kind(&self) -> PollErrorKind {
        match self.0 {
            PollErrorDetail::Shutdown => PollErrorKind::Shutdown,
            PollErrorDetail::NoSuchAssociation(_) => PollErrorKind::NoSuchAssociation,
            PollErrorDetail::NoSuchPoll(_) => PollErrorKind::NoSuchPoll,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum PollErrorDetail {
    /// the master task has shutdown
    #[error("operation failed b/c the master has been shutdown")]
    Shutdown,
    /// no association with the specified address exists
    #[error("no association with address: {0}")]
    NoSuchAssociation(EndpointAddress),
    /// the association has no poll with this id: it was removed, or belongs to another association
    #[error("association {} has no poll {}", .0.address(), .0.serial())]
    NoSuchPoll(PollId),
}

/// Errors that can occur when verifying the response to a command request
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum CommandResponseError {
    /// Outstation indicated that a command was not SUCCESS for the specified reason
    #[error("command status value other than Success was returned: {0:?}")]
    BadStatus(CommandStatus),
    /// Number of headers in the response doesn't match the number in the request
    #[error("response did not contain the same number of object headers as the request")]
    HeaderCountMismatch,
    /// Header in the response doesn't match the request
    #[error("response contained a header type different than the request")]
    HeaderTypeMismatch,
    /// Number of objects in one of the headers doesn't match the request
    #[error("response header does not have the same number of objects as the request")]
    ObjectCountMismatch,
    /// Value in one of the objects in the response doesn't match the request
    #[error("a value other than the status is different in the response than the request")]
    ObjectValueMismatch,
}

/// Parent error type for time sync tasks
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct TimeSyncError(pub(crate) TimeSyncErrorDetail);

/// What kind of [`TimeSyncError`] occurred
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TimeSyncErrorKind {
    /// A clock rollback was detected
    ClockRollback,
    /// The time delay the outstation reported exceeded the response delay
    BadOutstationTimeDelay,
    /// The time calculation would overflow its representation
    Overflow,
    /// The outstation didn't clear its NEED_TIME bit
    StillNeedsTime,
    /// The task failed
    Task(TaskErrorKind),
}

impl TimeSyncError {
    /// What kind of error this is
    pub fn kind(&self) -> TimeSyncErrorKind {
        match self.0 {
            TimeSyncErrorDetail::Task(err) => TimeSyncErrorKind::Task(err.kind()),
            TimeSyncErrorDetail::ClockRollback => TimeSyncErrorKind::ClockRollback,
            TimeSyncErrorDetail::BadOutstationTimeDelay(_) => {
                TimeSyncErrorKind::BadOutstationTimeDelay
            }
            TimeSyncErrorDetail::Overflow => TimeSyncErrorKind::Overflow,
            TimeSyncErrorDetail::StillNeedsTime => TimeSyncErrorKind::StillNeedsTime,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TimeSyncErrorDetail {
    /// Error occurred during task execution
    #[error("{0}")]
    Task(TaskErrorDetail),
    /// Clock rollback was detected
    #[error("detected a clock rollback")]
    ClockRollback,
    /// Outstation time not return a value time delay
    #[error("outstation time delay ({0}) exceeded the response delay")]
    BadOutstationTimeDelay(u16),
    /// Time calculation would overflow its representation
    #[error("overflow in calculation")]
    Overflow,
    /// Outstation did not clear its NEED_TIME bit
    #[error("outstation did not clear NEED_TIME bit")]
    StillNeedsTime,
}

/// Parent error type for command tasks
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct CommandError(pub(crate) CommandErrorDetail);

/// What kind of [`CommandError`] occurred
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CommandErrorKind {
    /// The outstation returned this command status, which isn't success
    BadStatus(CommandStatus),
    /// The headers or values of the response don't echo the request
    HeaderMismatch,
    /// The task failed
    Task(TaskErrorKind),
}

impl CommandError {
    /// What kind of error this is
    pub fn kind(&self) -> CommandErrorKind {
        match self.0 {
            CommandErrorDetail::Task(err) => CommandErrorKind::Task(err.kind()),
            CommandErrorDetail::Response(CommandResponseError::BadStatus(status)) => {
                CommandErrorKind::BadStatus(status)
            }
            CommandErrorDetail::Response(
                CommandResponseError::HeaderCountMismatch
                | CommandResponseError::HeaderTypeMismatch
                | CommandResponseError::ObjectCountMismatch
                | CommandResponseError::ObjectValueMismatch,
            ) => CommandErrorKind::HeaderMismatch,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum CommandErrorDetail {
    /// Failed b/c of a generic task execution error
    #[error("{0}")]
    Task(TaskErrorDetail),
    /// Failed b/c of an unexpected response to Select, Operate, or DirectOperate
    #[error("{0}")]
    Response(CommandResponseError),
}

impl From<AssociationErrorDetail> for AssociationError {
    fn from(kind: AssociationErrorDetail) -> Self {
        Self(kind)
    }
}

impl From<TaskErrorDetail> for TaskError {
    fn from(kind: TaskErrorDetail) -> Self {
        Self(kind)
    }
}

impl From<PollErrorDetail> for PollError {
    fn from(kind: PollErrorDetail) -> Self {
        Self(kind)
    }
}

impl From<CommandErrorDetail> for CommandError {
    fn from(kind: CommandErrorDetail) -> Self {
        Self(kind)
    }
}

impl From<TaskErrorDetail> for CommandError {
    fn from(err: TaskErrorDetail) -> Self {
        Self(err.into())
    }
}

impl From<TimeSyncErrorDetail> for TimeSyncError {
    fn from(kind: TimeSyncErrorDetail) -> Self {
        Self(kind)
    }
}

impl From<TaskErrorDetail> for TimeSyncError {
    fn from(err: TaskErrorDetail) -> Self {
        Self(err.into())
    }
}

impl From<BadEncoding> for TaskErrorDetail {
    fn from(err: BadEncoding) -> Self {
        TaskErrorDetail::BadEncoding(err)
    }
}

impl From<AttrWriteError> for TaskErrorDetail {
    fn from(value: AttrWriteError) -> Self {
        match value {
            AttrWriteError::Cursor => TaskErrorDetail::WriteError,
            AttrWriteError::TooLong(x) => BadEncoding::Attribute(x).into(),
        }
    }
}

impl From<scursor::WriteError> for TaskErrorDetail {
    fn from(err: scursor::WriteError) -> Self {
        match err {
            // no buffer size can hold a value its field can't
            scursor::WriteError::NumericOverflow => BadEncoding::FieldOverflow.into(),
            scursor::WriteError::WriteOverflow { .. } | scursor::WriteError::BadSeek { .. } => {
                TaskErrorDetail::WriteError
            }
        }
    }
}

impl From<file::WriteError> for TaskErrorDetail {
    fn from(err: file::WriteError) -> Self {
        match err {
            file::WriteError::WriteError(err) => err.into(),
            file::WriteError::Overflow => BadEncoding::FieldOverflow.into(),
        }
    }
}

impl From<EndReason> for TaskErrorDetail {
    fn from(reason: EndReason) -> Self {
        match reason {
            EndReason::Disconnected => TaskErrorDetail::Disconnected,
            EndReason::Disabled => TaskErrorDetail::Disabled,
            EndReason::Shutdown => TaskErrorDetail::Shutdown,
            EndReason::Link(fault) => TaskErrorDetail::Link(fault),
            EndReason::Io(fault) => TaskErrorDetail::Io(fault),
        }
    }
}

impl From<ObjectParseError> for TaskErrorDetail {
    fn from(err: ObjectParseError) -> Self {
        TaskErrorDetail::MalformedResponse(err)
    }
}

impl From<SingleHeaderError> for TaskErrorDetail {
    fn from(err: SingleHeaderError) -> Self {
        match err {
            SingleHeaderError::BadParse(err) => TaskErrorDetail::MalformedResponse(err),
            SingleHeaderError::NoHeaders | SingleHeaderError::MoreThanOneHeader => {
                TaskErrorDetail::UnexpectedResponseHeaders
            }
        }
    }
}

impl From<NoAssociation> for TaskErrorDetail {
    fn from(x: NoAssociation) -> Self {
        TaskErrorDetail::NoSuchAssociation(x.address)
    }
}

impl From<NoAssociation> for PollErrorDetail {
    fn from(x: NoAssociation) -> Self {
        PollErrorDetail::NoSuchAssociation(x.address)
    }
}

impl From<CommandResponseError> for CommandErrorDetail {
    fn from(err: CommandResponseError) -> Self {
        CommandErrorDetail::Response(err)
    }
}

impl From<TaskErrorDetail> for CommandErrorDetail {
    fn from(err: TaskErrorDetail) -> Self {
        CommandErrorDetail::Task(err)
    }
}

impl From<TaskError> for CommandError {
    fn from(err: TaskError) -> Self {
        CommandError(CommandErrorDetail::Task(err.0))
    }
}

impl From<TaskErrorDetail> for TimeSyncErrorDetail {
    fn from(err: TaskErrorDetail) -> Self {
        TimeSyncErrorDetail::Task(err)
    }
}

impl From<TaskError> for TimeSyncError {
    fn from(err: TaskError) -> Self {
        TimeSyncError(TimeSyncErrorDetail::Task(err.0))
    }
}

impl From<Shutdown> for AssociationError {
    fn from(_: Shutdown) -> Self {
        AssociationError(AssociationErrorDetail::Shutdown)
    }
}

impl From<Shutdown> for TaskError {
    fn from(_: Shutdown) -> Self {
        TaskError(TaskErrorDetail::Shutdown)
    }
}

impl From<Shutdown> for CommandError {
    fn from(_: Shutdown) -> Self {
        TaskErrorDetail::Shutdown.into()
    }
}

impl From<Shutdown> for TimeSyncError {
    fn from(_: Shutdown) -> Self {
        TaskErrorDetail::Shutdown.into()
    }
}

impl From<Shutdown> for PollError {
    fn from(_: Shutdown) -> Self {
        PollError(PollErrorDetail::Shutdown)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::app::FileStatus;
    use crate::app::QualifierCode;
    use crate::app::variations::Variation;
    use crate::link::error::{FrameError, LogicError};
    use crate::master::file::FileErrorDetail;
    use crate::master::{FileError, FileErrorKind};

    // what tests write as `.into()`; production code goes through the detail types
    impl From<ObjectParseError> for TaskError {
        fn from(err: ObjectParseError) -> Self {
            Self(err.into())
        }
    }

    impl From<BadEncoding> for TaskError {
        fn from(err: BadEncoding) -> Self {
            Self(err.into())
        }
    }

    impl From<CommandResponseError> for CommandError {
        fn from(err: CommandResponseError) -> Self {
            Self(err.into())
        }
    }

    // catches a session end that fails its tasks with another cause than its own, such as a link
    // fault reported as a lost connection
    #[test]
    fn a_session_end_fails_tasks_with_its_own_cause() {
        let fault = LinkFault::from(ParseError::BadFrame(FrameError::BadHeaderCrc));
        let rows = [
            (EndReason::Disconnected, TaskErrorDetail::Disconnected),
            (EndReason::Disabled, TaskErrorDetail::Disabled),
            (EndReason::Shutdown, TaskErrorDetail::Shutdown),
            (EndReason::Link(fault), TaskErrorDetail::Link(fault)),
        ];
        for (reason, detail) in rows {
            assert_eq!(TaskErrorDetail::from(reason), detail, "{reason:?}");
        }
        #[cfg(feature = "std")]
        {
            let io = IoFault::from(std::io::ErrorKind::ConnectionReset);
            assert_eq!(
                TaskErrorDetail::from(EndReason::Io(io)),
                TaskErrorDetail::Io(io)
            );
        }
    }

    // catches a malformed response classified without its parse error's cause
    #[test]
    fn a_malformed_response_is_classified_by_its_cause() {
        let kind = |err: ObjectParseError| TaskError::from(err).kind();
        assert_eq!(
            kind(ObjectParseError::UnknownGroupVariation(1, 9)),
            TaskErrorKind::UnsupportedResponse
        );
        assert_eq!(
            kind(ObjectParseError::InvalidQualifierForVariation(
                Variation::Group111(5),
                QualifierCode::Range8,
            )),
            TaskErrorKind::UnsupportedOrBadResponse
        );
        assert_eq!(
            kind(ObjectParseError::InsufficientBytes),
            TaskErrorKind::BadResponse
        );
    }

    // catches a nested task error classified as something other than its own kind
    #[test]
    fn a_task_error_inside_another_keeps_its_kind() {
        let task = TaskErrorDetail::ResponseTimeout;
        assert_eq!(
            CommandError::from(task).kind(),
            CommandErrorKind::Task(TaskErrorKind::ResponseTimeout)
        );
        assert_eq!(
            TimeSyncError::from(task).kind(),
            TimeSyncErrorKind::Task(TaskErrorKind::ResponseTimeout)
        );
        assert_eq!(
            FileError::from(task).kind(),
            FileErrorKind::Task(TaskErrorKind::ResponseTimeout)
        );
    }

    // catches a file error classified as the wrong kind
    #[test]
    fn every_file_error_detail_has_its_kind() {
        let rows = [
            (
                FileErrorDetail::BadStatus(FileStatus::PermissionDenied),
                FileErrorKind::BadStatus(FileStatus::PermissionDenied),
            ),
            (FileErrorDetail::WrongHandle, FileErrorKind::WrongHandle),
            (FileErrorDetail::NoPermission, FileErrorKind::NoPermission),
            (FileErrorDetail::BadBlockNum, FileErrorKind::BadBlockNum),
            (FileErrorDetail::BadBlockSize, FileErrorKind::BadBlockSize),
            (FileErrorDetail::AbortByUser, FileErrorKind::AbortByUser),
            (
                FileErrorDetail::MaxLengthExceeded,
                FileErrorKind::MaxLengthExceeded,
            ),
        ];
        for (detail, kind) in rows {
            assert_eq!(FileError::from(detail).kind(), kind, "{detail:?}");
        }
    }

    // catches a task error detail classified as the wrong kind, which the FFI reports to users
    #[test]
    fn every_task_error_detail_has_its_kind() {
        let bad_frame = LinkFault::from(FrameError::BadHeaderCrc);
        let bug = LinkFault::from(LogicError::Read);
        let rows = [
            (
                TaskErrorDetail::TooManyRequests,
                TaskErrorKind::TooManyRequests,
            ),
            (TaskErrorDetail::Link(bad_frame), TaskErrorKind::BadFrame),
            (TaskErrorDetail::Link(bug), TaskErrorKind::Internal),
            #[cfg(feature = "std")]
            (
                TaskErrorDetail::Io(std::io::ErrorKind::ConnectionReset.into()),
                TaskErrorKind::Io,
            ),
            (TaskErrorDetail::Disconnected, TaskErrorKind::Io),
            (TaskErrorDetail::MalformedHeader, TaskErrorKind::BadResponse),
            (TaskErrorDetail::NoConnection, TaskErrorKind::NoConnection),
            (TaskErrorDetail::Disabled, TaskErrorKind::NoConnection),
            (
                TaskErrorDetail::RejectedByIin2(Iin::default()),
                TaskErrorKind::IinError,
            ),
            (
                TaskErrorDetail::UnexpectedResponseHeaders,
                TaskErrorKind::BadResponse,
            ),
            (
                TaskErrorDetail::NonFinWithoutCon,
                TaskErrorKind::BadResponse,
            ),
            (TaskErrorDetail::UnexpectedFir, TaskErrorKind::BadResponse),
            (
                TaskErrorDetail::MultiFragmentResponse,
                TaskErrorKind::BadResponse,
            ),
            (
                TaskErrorDetail::ResponseTimeout,
                TaskErrorKind::ResponseTimeout,
            ),
            (TaskErrorDetail::WriteError, TaskErrorKind::WriteError),
            (
                TaskErrorDetail::BadEncoding(BadEncoding::UndefinedVariation(
                    Variation::Group1Var0,
                )),
                TaskErrorKind::BadEncoding,
            ),
            (
                TaskErrorDetail::NoSuchAssociation(EndpointAddress::raw(1)),
                TaskErrorKind::AssociationRemoved,
            ),
            (TaskErrorDetail::Shutdown, TaskErrorKind::Shutdown),
            (
                TaskErrorDetail::SystemTimeNotAvailable,
                TaskErrorKind::SystemTimeNotAvailable,
            ),
            (TaskErrorDetail::ReadAborted, TaskErrorKind::ReadAborted),
            (
                TaskErrorDetail::OperationFailed,
                TaskErrorKind::OperationFailed,
            ),
        ];
        for (detail, kind) in rows {
            assert_eq!(TaskError(detail).kind(), kind, "{detail:?}");
        }
    }

    // catches an error of a request or a time sync, a poll or an association change classified as
    // the wrong kind
    #[test]
    fn every_other_master_error_detail_has_its_kind() {
        let address = EndpointAddress::raw(1);
        let command = [
            (
                CommandError::from(CommandResponseError::BadStatus(CommandStatus::NotSupported)),
                CommandErrorKind::BadStatus(CommandStatus::NotSupported),
            ),
            (
                CommandResponseError::HeaderCountMismatch.into(),
                CommandErrorKind::HeaderMismatch,
            ),
            (
                CommandResponseError::HeaderTypeMismatch.into(),
                CommandErrorKind::HeaderMismatch,
            ),
            (
                CommandResponseError::ObjectCountMismatch.into(),
                CommandErrorKind::HeaderMismatch,
            ),
            (
                CommandResponseError::ObjectValueMismatch.into(),
                CommandErrorKind::HeaderMismatch,
            ),
        ];
        for (err, kind) in command {
            assert_eq!(err.kind(), kind, "{err:?}");
        }
        let time_sync = [
            (
                TimeSyncErrorDetail::ClockRollback,
                TimeSyncErrorKind::ClockRollback,
            ),
            (
                TimeSyncErrorDetail::BadOutstationTimeDelay(1),
                TimeSyncErrorKind::BadOutstationTimeDelay,
            ),
            (TimeSyncErrorDetail::Overflow, TimeSyncErrorKind::Overflow),
            (
                TimeSyncErrorDetail::StillNeedsTime,
                TimeSyncErrorKind::StillNeedsTime,
            ),
        ];
        for (detail, kind) in time_sync {
            assert_eq!(TimeSyncError(detail).kind(), kind, "{detail:?}");
        }
        let poll = [
            (PollErrorDetail::Shutdown, PollErrorKind::Shutdown),
            (
                PollErrorDetail::NoSuchAssociation(address),
                PollErrorKind::NoSuchAssociation,
            ),
            (
                PollErrorDetail::NoSuchPoll(PollId::from_raw_parts(address, 1)),
                PollErrorKind::NoSuchPoll,
            ),
        ];
        for (detail, kind) in poll {
            assert_eq!(PollError(detail).kind(), kind, "{detail:?}");
        }
        let association = [
            (
                AssociationErrorDetail::Shutdown,
                AssociationErrorKind::Shutdown,
            ),
            (
                AssociationErrorDetail::DuplicateAddress(address),
                AssociationErrorKind::DuplicateAddress,
            ),
        ];
        for (detail, kind) in association {
            assert_eq!(AssociationError(detail).kind(), kind, "{detail:?}");
        }
    }
}
