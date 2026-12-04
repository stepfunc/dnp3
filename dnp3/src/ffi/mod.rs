// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Internal bridge for `dnp3-ffi`. Not part of the public Rust API and exempt from semver.
//!
//! Everything only the bindings need lives here, behind the one `ffi` feature gate in `lib.rs`.
//! Don't add `#[cfg(feature = "ffi")]` items elsewhere in the crate: this module is inside the
//! crate, so it reaches `pub(crate)` constructors and fields, and the public types stay free of
//! FFI-only methods. Two kinds of `cfg_attr(not(feature = "ffi"), ...)` are the exception: public
//! enums are `non_exhaustive` except under `ffi`, which has no semver and matches them
//! exhaustively, and crate-private code only this module uses expects `dead_code` without `ffi`.

pub mod requests;

use crate::app::{ParseErrorCause, Shutdown};
use crate::link::EndpointAddress;
use crate::master::error::{
    AssociationError, AssociationErrorKind, CommandError, CommandErrorKind, CommandResponseError,
    PollError, PollErrorKind, TaskError, TaskErrorKind, TimeSyncError, TimeSyncErrorKind,
};
use crate::master::file::BlockNumber;
use crate::master::file::{FileError, FileErrorKind};
use crate::master::poll::PollId;
use crate::master::Channel;
use crate::master::{
    AssociationHandle, MasterApplication, MasterChannel, PollHandle, UdpMasterChannel,
};
use crate::outstation::database::{AttrDefError, AttrDefErrorKind};

/// Construct a [`Shutdown`] value for FFI promise drop handlers.
pub fn shutdown() -> Shutdown {
    Shutdown
}

/// The queue to a master task, which both kinds of channel share
pub struct Requests<A: MasterApplication>(pub(crate) Channel<A>);

impl<A: MasterApplication> Clone for Requests<A> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<A: MasterApplication> std::fmt::Debug for Requests<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Requests").field(&self.0).finish()
    }
}

impl<A: MasterApplication> Requests<A> {
    /// Shut the master down
    pub fn shutdown(&self) {
        self.0.shutdown();
    }

    /// Enable the master's communication
    pub async fn enable(&self) -> Result<(), Shutdown> {
        self.0.enable().await
    }

    /// Disable the master's communication
    pub async fn disable(&self) -> Result<(), Shutdown> {
        self.0.disable().await
    }

    /// The master's decode level
    pub async fn get_decode_level(&self) -> Result<crate::decode::DecodeLevel, Shutdown> {
        self.0.get_decode_level().await
    }

    /// Remove the association with `address`
    pub async fn remove_association(&self, address: EndpointAddress) -> Result<(), Shutdown> {
        self.0.remove_association(address).await
    }
}

impl<A: MasterApplication> From<&MasterChannel<A>> for Requests<A> {
    fn from(channel: &MasterChannel<A>) -> Self {
        Self(channel.inner().clone())
    }
}

impl<A: MasterApplication> From<&UdpMasterChannel<A>> for Requests<A> {
    fn from(channel: &UdpMasterChannel<A>) -> Self {
        Self(channel.inner().clone())
    }
}

/// A handle to the association with `address` on the master `requests` reach, which the bindings
/// identify by address
pub fn association<A: MasterApplication>(
    address: EndpointAddress,
    requests: &Requests<A>,
) -> AssociationHandle<A> {
    AssociationHandle::new(address, requests.0.clone())
}

/// A handle to the poll with `serial` of the association with `address` on the master `requests`
/// reach, which the bindings identify by the address and the serial
///
/// The master checks at dispatch that the association has a poll with this serial.
pub fn poll<A: MasterApplication>(
    address: EndpointAddress,
    serial: u64,
    requests: &Requests<A>,
) -> PollHandle<A> {
    PollHandle::new(requests.0.clone(), PollId { address, serial })
}

/// The serial by which the bindings identify `poll`, with the address of its association
pub fn poll_id<A: MasterApplication>(poll: &PollHandle<A>) -> u64 {
    poll.id.serial
}

/// A file block number from its raw value, top bit included
pub fn block_number(raw: u32) -> BlockNumber {
    BlockNumber::new(raw)
}

/// Classification of [`TaskError`] for the FFI bindings.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TaskErrorClass {
    /// Too many user requests are queued.
    TooManyRequests,
    /// No active connection or link/transport failure.
    NoConnection,
    /// Response objects use an unsupported encoding.
    UnsupportedResponse,
    /// Response is malformed or unexpected.
    BadResponse,
    /// Response qualifier is unsupported or invalid.
    UnsupportedOrBadResponse,
    /// Response timed out.
    ResponseTimeout,
    /// Request could not be serialized into the transmit buffer.
    WriteError,
    /// Target association was removed or does not exist.
    AssociationRemoved,
    /// Master task was shut down.
    Shutdown,
    /// Request data could not be encoded.
    BadEncoding,
    /// Outstation rejected the request with IIN2 error bits.
    IinError,
    /// System time was not available.
    SystemTimeNotAvailable,
}

impl From<TaskErrorKind> for TaskErrorClass {
    fn from(err: TaskErrorKind) -> Self {
        match err {
            TaskErrorKind::TooManyRequests => Self::TooManyRequests,
            TaskErrorKind::Link(_)
            | TaskErrorKind::Io(_)
            | TaskErrorKind::Transport
            | TaskErrorKind::NoConnection
            | TaskErrorKind::Disabled => Self::NoConnection,
            TaskErrorKind::MalformedResponse(err) => match err.cause() {
                ParseErrorCause::Unsupported => Self::UnsupportedResponse,
                ParseErrorCause::Invalid => Self::BadResponse,
                ParseErrorCause::UnsupportedOrInvalid => Self::UnsupportedOrBadResponse,
            },
            TaskErrorKind::UnexpectedResponseHeaders
            | TaskErrorKind::NonFinWithoutCon
            | TaskErrorKind::NeverReceivedFir
            | TaskErrorKind::UnexpectedFir
            | TaskErrorKind::MultiFragmentResponse => Self::BadResponse,
            TaskErrorKind::ResponseTimeout => Self::ResponseTimeout,
            TaskErrorKind::WriteError => Self::WriteError,
            TaskErrorKind::NoSuchAssociation(_) => Self::AssociationRemoved,
            TaskErrorKind::Shutdown => Self::Shutdown,
            TaskErrorKind::BadEncoding(_) => Self::BadEncoding,
            TaskErrorKind::RejectedByIin2(_) => Self::IinError,
            TaskErrorKind::SystemTimeNotAvailable => Self::SystemTimeNotAvailable,
        }
    }
}

impl From<TaskError> for TaskErrorClass {
    fn from(err: TaskError) -> Self {
        Self::from(err.0)
    }
}

/// Classification of [`CommandError`] for the FFI bindings.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CommandErrorClass {
    /// Outstation returned a non-success command status.
    BadStatus,
    /// Response headers or values did not echo the request.
    HeaderMismatch,
    /// Underlying task failure.
    Task(TaskErrorClass),
}

impl From<CommandError> for CommandErrorClass {
    fn from(err: CommandError) -> Self {
        match err.0 {
            CommandErrorKind::Task(task) => Self::Task(task.into()),
            CommandErrorKind::Response(CommandResponseError::BadStatus(_)) => Self::BadStatus,
            CommandErrorKind::Response(
                CommandResponseError::HeaderCountMismatch
                | CommandResponseError::HeaderTypeMismatch
                | CommandResponseError::ObjectCountMismatch
                | CommandResponseError::ObjectValueMismatch,
            ) => Self::HeaderMismatch,
        }
    }
}

/// Classification of [`TimeSyncError`] for the FFI bindings.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TimeSyncErrorClass {
    /// Detected a clock rollback.
    ClockRollback,
    /// Outstation time delay exceeded response delay.
    BadOutstationTimeDelay,
    /// Overflow in time calculation.
    Overflow,
    /// Outstation did not clear NEED_TIME.
    StillNeedsTime,
    /// Underlying task failure.
    Task(TaskErrorClass),
}

impl From<TimeSyncError> for TimeSyncErrorClass {
    fn from(err: TimeSyncError) -> Self {
        match err.0 {
            TimeSyncErrorKind::Task(task) => Self::Task(task.into()),
            TimeSyncErrorKind::ClockRollback => Self::ClockRollback,
            TimeSyncErrorKind::BadOutstationTimeDelay(_) => Self::BadOutstationTimeDelay,
            TimeSyncErrorKind::Overflow => Self::Overflow,
            TimeSyncErrorKind::StillNeedsTime => Self::StillNeedsTime,
        }
    }
}

/// Classification of [`FileError`] for the FFI bindings.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FileErrorClass {
    /// Outstation returned a non-success file status.
    BadStatus,
    /// Outstation denied permission.
    NoPermission,
    /// Received an unexpected block number.
    BadBlockNum,
    /// Transfer aborted by user.
    AbortByUser,
    /// Exceeded maximum configured length.
    MaxLengthExceeded,
    /// Returned file handle did not match request.
    WrongHandle,
    /// Underlying task failure.
    Task(TaskErrorClass),
}

impl From<FileError> for FileErrorClass {
    fn from(err: FileError) -> Self {
        match err.0 {
            FileErrorKind::BadStatus(_) => Self::BadStatus,
            FileErrorKind::NoPermission => Self::NoPermission,
            FileErrorKind::BadBlockNum => Self::BadBlockNum,
            FileErrorKind::AbortByUser => Self::AbortByUser,
            FileErrorKind::MaxLengthExceeded => Self::MaxLengthExceeded,
            FileErrorKind::WrongHandle => Self::WrongHandle,
            FileErrorKind::Task(task) => Self::Task(task.into()),
        }
    }
}

/// Classification of [`AssociationError`] for the FFI bindings.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AssociationErrorClass {
    /// Master task has shut down.
    Shutdown,
    /// Duplicate association address.
    DuplicateAddress,
}

impl From<AssociationError> for AssociationErrorClass {
    fn from(err: AssociationError) -> Self {
        match err.0 {
            AssociationErrorKind::Shutdown => Self::Shutdown,
            AssociationErrorKind::DuplicateAddress(_) => Self::DuplicateAddress,
        }
    }
}

/// Classification of [`PollError`] for the FFI bindings.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PollErrorClass {
    /// Master task has shut down.
    Shutdown,
    /// Target association does not exist.
    NoSuchAssociation,
    /// The poll's READ doesn't fit in the transmit buffer or names an undefined variation.
    InvalidRequest,
    /// The association has no poll with this id.
    NoSuchPoll,
}

impl From<PollError> for PollErrorClass {
    fn from(err: PollError) -> Self {
        match err.0 {
            PollErrorKind::Shutdown => Self::Shutdown,
            PollErrorKind::NoSuchAssociation(_) => Self::NoSuchAssociation,
            PollErrorKind::InvalidRequest(_) => Self::InvalidRequest,
            PollErrorKind::NoSuchPoll(_) => Self::NoSuchPoll,
        }
    }
}

/// Classification of [`AttrDefError`] for the FFI bindings.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AttrDefErrorClass {
    /// Attribute is already defined.
    AlreadyDefined,
    /// Attribute type does not match expected type.
    BadType,
    /// Reserved variation cannot be defined.
    ReservedVariation,
    /// Attribute is not writable.
    NotWritable,
    /// Attribute value cannot be encoded.
    BadValue,
}

impl From<AttrDefError> for AttrDefErrorClass {
    fn from(err: AttrDefError) -> Self {
        match err.0 {
            AttrDefErrorKind::AlreadyDefined => Self::AlreadyDefined,
            AttrDefErrorKind::BadType(_) => Self::BadType,
            AttrDefErrorKind::ReservedVariation(_) => Self::ReservedVariation,
            AttrDefErrorKind::NotWritable(_, _) => Self::NotWritable,
            AttrDefErrorKind::BadValue(_) => Self::BadValue,
        }
    }
}

/// Classification of [`crate::tcp::tls::TlsError`] for the FFI bindings.
#[cfg(feature = "enable-tls")]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TlsErrorClass {
    /// The configured DNS name is invalid.
    InvalidDnsName,
    /// Any other TLS configuration error.
    Other,
}

#[cfg(feature = "enable-tls")]
impl From<crate::tcp::tls::TlsError> for TlsErrorClass {
    fn from(err: crate::tcp::tls::TlsError) -> Self {
        match err.0 {
            crate::tcp::tls::TlsErrorKind::InvalidDnsName => Self::InvalidDnsName,
            crate::tcp::tls::TlsErrorKind::Config(_) => Self::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use super::*;
    use crate::link::error::{FrameError, LinkFault, ParseError};
    use crate::util::end::IoFault;

    #[test]
    fn a_task_failed_by_an_io_error_is_no_connection() {
        let err = TaskError(TaskErrorKind::Io(IoFault::from(ErrorKind::ConnectionReset)));
        assert_eq!(TaskErrorClass::from(err), TaskErrorClass::NoConnection);
    }

    #[test]
    fn a_task_failed_by_a_link_fault_is_no_connection() {
        let fault = LinkFault::from(ParseError::BadFrame(FrameError::BadHeaderCrc));
        let err = TaskError(TaskErrorKind::Link(fault));
        assert_eq!(TaskErrorClass::from(err), TaskErrorClass::NoConnection);
    }
}
