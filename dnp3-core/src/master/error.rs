// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::{AttrWriteError, BadAttribute};
use crate::app::control::{CommandStatus, ControlCode};
use crate::app::parse::parser::SingleHeaderError;
use crate::app::{Iin, ObjectParseError, ParseErrorCause, Shutdown, Variation};
use crate::link::error::LinkFault;
use crate::link::EndpointAddress;
use crate::master::association::NoAssociation;
use crate::master::file::FileMode;
use crate::master::poll::PollId;
use crate::transport::TransportResponseError;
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
    Attribute(BadAttribute),
    /// Control code whose fields encode to a byte that parses back to a different control code
    #[error("Control code does not encode to the same value: {0}")]
    ControlCode(ControlCode),
    /// Variation that names no object, such as group 0 variation 0, which a READ can't request
    #[error("{0} is not a defined object variation")]
    UndefinedVariation(Variation),
    /// File mode that can't open a file
    #[error("file mode {0:?} can't open a file")]
    FileMode(FileMode),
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
    /// There is no connection, or it failed at the link or transport layer
    NoConnection,
    /// The objects of the response use an encoding the master doesn't support
    UnsupportedResponse,
    /// The response is malformed or doesn't match the request
    BadResponse,
    /// The objects of the response use a qualifier the master doesn't support, or one that is
    /// invalid
    UnsupportedOrBadResponse,
    /// No response was received within the timeout
    ResponseTimeout,
    /// The request doesn't fit in the transmit buffer
    WriteError,
    /// The association was removed, or doesn't exist
    AssociationRemoved,
    /// The master has shut down
    Shutdown,
    /// The request's data can't be encoded
    BadEncoding,
    /// The outstation rejected the request with IIN2 error bits
    IinError,
    /// The master had no system time to synchronize the outstation with
    SystemTimeNotAvailable,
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
            Self::Link(_) | Self::Io(_) | Self::Transport | Self::NoConnection | Self::Disabled => {
                TaskErrorKind::NoConnection
            }
            Self::MalformedResponse(err) => match err.cause() {
                ParseErrorCause::Unsupported => TaskErrorKind::UnsupportedResponse,
                ParseErrorCause::Invalid => TaskErrorKind::BadResponse,
                ParseErrorCause::UnsupportedOrInvalid => TaskErrorKind::UnsupportedOrBadResponse,
            },
            Self::UnexpectedResponseHeaders
            | Self::NonFinWithoutCon
            | Self::NeverReceivedFir
            | Self::UnexpectedFir
            | Self::MultiFragmentResponse => TaskErrorKind::BadResponse,
            Self::ResponseTimeout => TaskErrorKind::ResponseTimeout,
            Self::WriteError => TaskErrorKind::WriteError,
            Self::NoSuchAssociation(_) => TaskErrorKind::AssociationRemoved,
            Self::Shutdown => TaskErrorKind::Shutdown,
            Self::BadEncoding(_) => TaskErrorKind::BadEncoding,
            Self::RejectedByIin2(_) => TaskErrorKind::IinError,
            Self::SystemTimeNotAvailable => TaskErrorKind::SystemTimeNotAvailable,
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
    /// An error occurred at the transport/app level
    #[error("malformed response")]
    Transport,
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
    /// Non-final response not requesting confirmation
    #[error("outstation responses with FIN == 0 must request confirmation")]
    NonFinWithoutCon,
    /// Received a non-FIR response when expecting the FIR bit
    #[error("received non-FIR response before receiving FIR")]
    NeverReceivedFir,
    /// Received FIR bit after already receiving FIR
    #[error("received FIR bit after already receiving FIR bit")]
    UnexpectedFir,
    /// Received a multi-fragmented response when expecting FIR/FIN
    #[error("received unexpected multi-fragment response")]
    MultiFragmentResponse,
    /// The response timed-out
    #[error("no response received within timeout")]
    ResponseTimeout,
    /// Insufficient buffer space to serialize the request or data can't be encoded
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

/// Why the master core refused a request. It already completed the request with the matching
/// error, so this is only for information
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refused {
    /// the master has no association with the request's address
    #[error("the master has no association with the request's address")]
    NoSuchAssociation,
    /// the master isn't communicating
    #[error("the master isn't communicating")]
    NoConnection,
    /// the association's queue of user requests is full
    #[error("the association's queue of user requests is full")]
    TooManyRequests,
}

impl Refused {
    /// The error a request to `address` refused for this reason fails with
    pub(crate) fn task_error(self, address: EndpointAddress) -> TaskErrorDetail {
        match self {
            Self::NoSuchAssociation => TaskErrorDetail::NoSuchAssociation(address),
            Self::NoConnection => TaskErrorDetail::NoConnection,
            Self::TooManyRequests => TaskErrorDetail::TooManyRequests,
        }
    }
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

impl CommandError {
    /// Returns the command status if the outstation rejected a command with a non-success status
    pub fn command_status(&self) -> Option<CommandStatus> {
        match self.0 {
            CommandErrorDetail::Response(CommandResponseError::BadStatus(status)) => Some(status),
            CommandErrorDetail::Task(_) | CommandErrorDetail::Response(_) => None,
        }
    }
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

impl From<CommandResponseError> for CommandError {
    fn from(err: CommandResponseError) -> Self {
        Self(err.into())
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
            AttrWriteError::BadAttribute(x) => BadEncoding::Attribute(x).into(),
        }
    }
}

impl From<scursor::WriteError> for TaskErrorDetail {
    fn from(_: scursor::WriteError) -> Self {
        TaskErrorDetail::WriteError
    }
}

impl From<EndReason> for TaskErrorDetail {
    fn from(reason: EndReason) -> Self {
        match reason {
            EndReason::Disconnected => TaskErrorDetail::NoConnection,
            EndReason::Disabled => TaskErrorDetail::Disabled,
            EndReason::Shutdown => TaskErrorDetail::Shutdown,
            EndReason::Link(fault) => TaskErrorDetail::Link(fault),
            EndReason::Io(fault) => TaskErrorDetail::Io(fault),
        }
    }
}

impl From<TransportResponseError> for TaskErrorDetail {
    fn from(_: TransportResponseError) -> Self {
        TaskErrorDetail::Transport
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
    use crate::app::variations::Variation;
    use crate::app::FileStatus;
    use crate::app::QualifierCode;
    use crate::link::error::FrameError;
    use crate::link::error::ParseError;
    use crate::master::file::FileErrorDetail;
    use crate::master::{FileError, FileErrorKind};

    #[test]
    fn command_status_accessor_returns_status_only_for_bad_status() {
        let status_err: CommandError =
            CommandResponseError::BadStatus(CommandStatus::NotSupported).into();
        assert_eq!(
            status_err.command_status(),
            Some(CommandStatus::NotSupported)
        );

        let mismatch: CommandError = CommandResponseError::HeaderCountMismatch.into();
        assert_eq!(mismatch.command_status(), None);

        let task_err: CommandError = TaskErrorDetail::ResponseTimeout.into();
        assert_eq!(task_err.command_status(), None);
    }

    #[test]
    fn task_error_words_parse_failures_by_cause() {
        let unsupported = TaskError::from(ObjectParseError::UnknownGroupVariation(1, 9));
        assert_eq!(
            unsupported.to_string(),
            "unsupported response content: unknown group/variation: g1v9"
        );

        let either = TaskError::from(ObjectParseError::InvalidQualifierForVariation(
            Variation::Group111(5),
            QualifierCode::Range8,
        ));
        assert_eq!(
            either.to_string(),
            "unsupported or invalid response content: Group111(5) may not be used with the qualifier: 1-byte start/stop (0x00)"
        );

        let malformed = TaskError::from(ObjectParseError::InsufficientBytes);
        assert_eq!(
            malformed.to_string(),
            "malformed response: insufficient bytes for object header"
        );
    }

    #[test]
    fn a_task_failed_by_a_lost_connection_is_no_connection() {
        let err = TaskError(TaskErrorDetail::from(EndReason::Disconnected));
        assert_eq!(err.kind(), TaskErrorKind::NoConnection);
    }

    #[cfg(feature = "std")]
    #[test]
    fn a_task_failed_by_an_io_error_is_no_connection() {
        let err = TaskError(TaskErrorDetail::Io(IoFault::from(
            std::io::ErrorKind::ConnectionReset,
        )));
        assert_eq!(err.kind(), TaskErrorKind::NoConnection);
    }

    // catches a session end that fails its tasks with another cause than its own, such as a link
    // fault reported as a lost connection
    #[test]
    fn a_session_end_fails_tasks_with_its_own_cause() {
        let fault = LinkFault::from(ParseError::BadFrame(FrameError::BadHeaderCrc));
        let rows = [
            (EndReason::Disconnected, TaskErrorDetail::NoConnection),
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
        let link = LinkFault::from(ParseError::BadFrame(FrameError::BadHeaderCrc));
        let rows = [
            (
                TaskErrorDetail::TooManyRequests,
                TaskErrorKind::TooManyRequests,
            ),
            (TaskErrorDetail::Link(link), TaskErrorKind::NoConnection),
            (TaskErrorDetail::Transport, TaskErrorKind::NoConnection),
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
            (
                TaskErrorDetail::NeverReceivedFir,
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
