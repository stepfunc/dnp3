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
use crate::master::poll::PollId;
use crate::transport::TransportResponseError;
use crate::util::end::{EndReason, IoFault};

/// Errors that can occur when adding an association
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AssociationError(pub(crate) AssociationErrorKind);

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AssociationErrorKind {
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
}

/// Errors that can occur while executing a master task
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct TaskError(pub(crate) TaskErrorKind);

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TaskErrorKind {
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

/// How a [`TaskErrorKind::MalformedResponse`] describes the response, by the parse error's cause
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
pub struct PollError(pub(crate) PollErrorKind);

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum PollErrorKind {
    /// the master task has shutdown
    #[error("operation failed b/c the master has been shutdown")]
    Shutdown,
    /// no association with the specified address exists
    #[error("no association with address: {0}")]
    NoSuchAssociation(EndpointAddress),
    /// the association has no poll with this id: it was removed, or belongs to another association
    #[error("association {} has no poll {}", .0.address, .0.serial)]
    NoSuchPoll(PollId),
}

/// Why the master core refused a request. It already completed the request with the matching
/// error, so this is only for information
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// the master has no association with the request's address
    NoSuchAssociation,
    /// the master isn't communicating
    NoConnection,
    /// the association's queue of user requests is full
    TooManyRequests,
}

impl Refused {
    /// The error a request to `address` refused for this reason fails with
    pub(crate) fn task_error(self, address: EndpointAddress) -> TaskErrorKind {
        match self {
            Self::NoSuchAssociation => TaskErrorKind::NoSuchAssociation(address),
            Self::NoConnection => TaskErrorKind::NoConnection,
            Self::TooManyRequests => TaskErrorKind::TooManyRequests,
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
pub struct TimeSyncError(pub(crate) TimeSyncErrorKind);

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TimeSyncErrorKind {
    /// Error occurred during task execution
    #[error("{0}")]
    Task(TaskErrorKind),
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
pub struct CommandError(pub(crate) CommandErrorKind);

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum CommandErrorKind {
    /// Failed b/c of a generic task execution error
    #[error("{0}")]
    Task(TaskErrorKind),
    /// Failed b/c of an unexpected response to Select, Operate, or DirectOperate
    #[error("{0}")]
    Response(CommandResponseError),
}

impl CommandError {
    /// Returns the command status if the outstation rejected a command with a non-success status
    pub fn command_status(&self) -> Option<CommandStatus> {
        match self.0 {
            CommandErrorKind::Response(CommandResponseError::BadStatus(status)) => Some(status),
            CommandErrorKind::Task(_) | CommandErrorKind::Response(_) => None,
        }
    }
}

impl From<AssociationErrorKind> for AssociationError {
    fn from(kind: AssociationErrorKind) -> Self {
        Self(kind)
    }
}

impl From<TaskErrorKind> for TaskError {
    fn from(kind: TaskErrorKind) -> Self {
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

impl From<PollErrorKind> for PollError {
    fn from(kind: PollErrorKind) -> Self {
        Self(kind)
    }
}

impl From<CommandErrorKind> for CommandError {
    fn from(kind: CommandErrorKind) -> Self {
        Self(kind)
    }
}

impl From<CommandResponseError> for CommandError {
    fn from(err: CommandResponseError) -> Self {
        Self(err.into())
    }
}

impl From<TaskErrorKind> for CommandError {
    fn from(err: TaskErrorKind) -> Self {
        Self(err.into())
    }
}

impl From<TimeSyncErrorKind> for TimeSyncError {
    fn from(kind: TimeSyncErrorKind) -> Self {
        Self(kind)
    }
}

impl From<TaskErrorKind> for TimeSyncError {
    fn from(err: TaskErrorKind) -> Self {
        Self(err.into())
    }
}

impl From<BadEncoding> for TaskErrorKind {
    fn from(err: BadEncoding) -> Self {
        TaskErrorKind::BadEncoding(err)
    }
}

impl From<AttrWriteError> for TaskErrorKind {
    fn from(value: AttrWriteError) -> Self {
        match value {
            AttrWriteError::Cursor => TaskErrorKind::WriteError,
            AttrWriteError::BadAttribute(x) => BadEncoding::Attribute(x).into(),
        }
    }
}

impl From<scursor::WriteError> for TaskErrorKind {
    fn from(_: scursor::WriteError) -> Self {
        TaskErrorKind::WriteError
    }
}

impl From<EndReason> for TaskErrorKind {
    fn from(reason: EndReason) -> Self {
        match reason {
            EndReason::Disabled => TaskErrorKind::Disabled,
            EndReason::Shutdown => TaskErrorKind::Shutdown,
            EndReason::Link(fault) => TaskErrorKind::Link(fault),
            EndReason::Io(fault) => TaskErrorKind::Io(fault),
        }
    }
}

impl From<TransportResponseError> for TaskErrorKind {
    fn from(_: TransportResponseError) -> Self {
        TaskErrorKind::Transport
    }
}

impl From<ObjectParseError> for TaskErrorKind {
    fn from(err: ObjectParseError) -> Self {
        TaskErrorKind::MalformedResponse(err)
    }
}

impl From<SingleHeaderError> for TaskErrorKind {
    fn from(err: SingleHeaderError) -> Self {
        match err {
            SingleHeaderError::BadParse(err) => TaskErrorKind::MalformedResponse(err),
            SingleHeaderError::NoHeaders | SingleHeaderError::MoreThanOneHeader => {
                TaskErrorKind::UnexpectedResponseHeaders
            }
        }
    }
}

impl From<NoAssociation> for TaskErrorKind {
    fn from(x: NoAssociation) -> Self {
        TaskErrorKind::NoSuchAssociation(x.address)
    }
}

impl From<NoAssociation> for PollErrorKind {
    fn from(x: NoAssociation) -> Self {
        PollErrorKind::NoSuchAssociation(x.address)
    }
}

impl From<CommandResponseError> for CommandErrorKind {
    fn from(err: CommandResponseError) -> Self {
        CommandErrorKind::Response(err)
    }
}

impl From<TaskErrorKind> for CommandErrorKind {
    fn from(err: TaskErrorKind) -> Self {
        CommandErrorKind::Task(err)
    }
}

impl From<TaskError> for CommandError {
    fn from(err: TaskError) -> Self {
        CommandError(CommandErrorKind::Task(err.0))
    }
}

impl From<TaskErrorKind> for TimeSyncErrorKind {
    fn from(err: TaskErrorKind) -> Self {
        TimeSyncErrorKind::Task(err)
    }
}

impl From<TaskError> for TimeSyncError {
    fn from(err: TaskError) -> Self {
        TimeSyncError(TimeSyncErrorKind::Task(err.0))
    }
}

impl From<Shutdown> for AssociationError {
    fn from(_: Shutdown) -> Self {
        AssociationError(AssociationErrorKind::Shutdown)
    }
}

impl From<Shutdown> for TaskError {
    fn from(_: Shutdown) -> Self {
        TaskError(TaskErrorKind::Shutdown)
    }
}

impl From<Shutdown> for CommandError {
    fn from(_: Shutdown) -> Self {
        TaskErrorKind::Shutdown.into()
    }
}

impl From<Shutdown> for TimeSyncError {
    fn from(_: Shutdown) -> Self {
        TaskErrorKind::Shutdown.into()
    }
}

impl From<Shutdown> for PollError {
    fn from(_: Shutdown) -> Self {
        PollError(PollErrorKind::Shutdown)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::app::variations::Variation;
    use crate::app::QualifierCode;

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

        let task_err: CommandError = TaskErrorKind::ResponseTimeout.into();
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
}
