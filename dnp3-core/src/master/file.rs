// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::master::TaskErrorKind;
use alloc::string::String;
use core::fmt::Debug;
use core::future::Future;

use crate::app::file::{FileStatus, FileType, Permissions};
use crate::app::parse::parser::SingleHeaderError;
use crate::app::{ObjectParseError, Shutdown, Timestamp};
use crate::master::error::{BadEncoding, TaskError, TaskErrorDetail};

/// Credentials for obtaining a file authorization token from the outstation
#[derive(Clone)]
pub struct FileCredentials {
    pub(crate) user_name: String,
    pub(crate) password: String,
}

impl FileCredentials {
    /// Credentials from a user name and password
    pub fn new(user_name: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            user_name: user_name.into(),
            password: password.into(),
        }
    }
}

impl Debug for FileCredentials {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FileCredentials")
            .field("user_name", &self.user_name)
            .finish_non_exhaustive()
    }
}

/// Information about a file or directory returned from the outstation
///
/// This is a user-facing representation of Group 70 Variation 7
#[derive(Clone, Debug)]
pub struct FileInfo {
    /// Name of the file or directory
    pub name: String,
    /// File or directory
    pub file_type: FileType,
    /// If a file, this represents its size in bytes. If a directory, this represents the number of
    /// files and directories it contains.
    pub size: u32,
    /// Time of creation as a DNP3 timestamp
    pub time_created: Timestamp,
    /// Permissions as defined in the protocol
    pub permissions: Permissions,
}

/// Configuration related to reading a file or a directory
#[derive(Copy, Clone, Debug)]
pub struct FileReadConfig {
    pub(crate) max_block_size: u16,
    /// the limit [`Self::max_file_size`] set, or `None` for each operation's own
    pub(crate) max_file_size: Option<usize>,
}

impl FileReadConfig {
    /// The limit a directory read sets when none is configured: a listing is collected whole
    /// before it's parsed
    const DIRECTORY_LIMIT: usize = 2048;

    /// Creates a new configuration with the maximum block size and each operation's own size
    /// limit: none for a file, 2048 bytes for a directory's listing
    pub fn new() -> Self {
        Self {
            max_block_size: u16::MAX,
            max_file_size: None,
        }
    }

    /// Creates a configuration for reading a directory, with the maximum block size and a limit
    /// of 2048 bytes
    pub fn directory() -> Self {
        Self {
            max_block_size: u16::MAX,
            max_file_size: Some(Self::DIRECTORY_LIMIT),
        }
    }

    /// The limit on the bytes a file read accepts
    pub(crate) fn file_limit(self) -> usize {
        self.max_file_size.unwrap_or(usize::MAX)
    }

    /// The limit on the bytes of a directory's listing a directory read accepts
    pub(crate) fn directory_limit(self) -> usize {
        self.max_file_size.unwrap_or(Self::DIRECTORY_LIMIT)
    }

    /// Maximum block size requested by the master during the file open (default: `u16::MAX`)
    #[must_use]
    pub fn max_block_size(self, value: u16) -> Self {
        Self {
            max_block_size: value,
            ..self
        }
    }

    /// Maximum file size accepted by the master (default: none for a file, 2048 bytes for a
    /// directory's listing), which applies to every operation, including `usize::MAX`
    ///
    /// This limit applies to the total number of bytes actually returned in READ operations,
    /// including a directory's information. The file size reported by the outstation in the OPEN
    /// response is not checked against it.
    #[must_use]
    pub fn max_file_size(self, value: usize) -> Self {
        Self {
            max_file_size: Some(value),
            ..self
        }
    }
}

impl Default for FileReadConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// Errors that can occur during file operations
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct FileError(pub(crate) FileErrorDetail);

/// What kind of [`FileError`] occurred
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileErrorKind {
    /// The outstation returned this file status, which isn't success
    BadStatus(FileStatus),
    /// The outstation denied permission
    NoPermission,
    /// A block arrived with an unexpected number
    BadBlockNum,
    /// The user aborted the transfer
    AbortByUser,
    /// The file exceeded the maximum length configured
    MaxLengthExceeded,
    /// The file handle the outstation returned doesn't match the request
    WrongHandle,
    /// The task failed
    Task(TaskErrorKind),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum FileErrorDetail {
    /// Outstation returned an error status code
    #[error("bad status code: {0:?}")]
    BadStatus(FileStatus),
    /// File handle returned did not match request
    #[error("file handle returned by outstation did not match the request")]
    WrongHandle,
    /// Outstation indicated no permission to access file
    #[error("no permission")]
    NoPermission,
    /// Received an unexpected block number
    #[error("bad block number")]
    BadBlockNum,
    /// File transfer aborted by user
    #[error("aborted by user")]
    AbortByUser,
    /// Exceeded the maximum length specified by the user
    #[error("exceeded maximum received length")]
    MaxLengthExceeded,
    /// Generic task error occurred
    #[error("{0}")]
    Task(TaskErrorDetail),
}

impl FileError {
    /// What kind of error this is
    pub fn kind(&self) -> FileErrorKind {
        match self.0 {
            FileErrorDetail::BadStatus(status) => FileErrorKind::BadStatus(status),
            FileErrorDetail::WrongHandle => FileErrorKind::WrongHandle,
            FileErrorDetail::NoPermission => FileErrorKind::NoPermission,
            FileErrorDetail::BadBlockNum => FileErrorKind::BadBlockNum,
            FileErrorDetail::AbortByUser => FileErrorKind::AbortByUser,
            FileErrorDetail::MaxLengthExceeded => FileErrorKind::MaxLengthExceeded,
            FileErrorDetail::Task(err) => FileErrorKind::Task(err.kind()),
        }
    }

    /// Returns the file status if the outstation reported a non-success file status
    pub fn file_status(&self) -> Option<FileStatus> {
        match self.0 {
            FileErrorDetail::BadStatus(status) => Some(status),
            FileErrorDetail::WrongHandle
            | FileErrorDetail::NoPermission
            | FileErrorDetail::BadBlockNum
            | FileErrorDetail::AbortByUser
            | FileErrorDetail::MaxLengthExceeded
            | FileErrorDetail::Task(_) => None,
        }
    }
}

impl From<FileErrorDetail> for FileError {
    fn from(kind: FileErrorDetail) -> Self {
        Self(kind)
    }
}

impl From<TaskErrorDetail> for FileError {
    fn from(err: TaskErrorDetail) -> Self {
        Self(err.into())
    }
}

impl From<ObjectParseError> for FileError {
    fn from(err: ObjectParseError) -> Self {
        Self(err.into())
    }
}

impl From<Shutdown> for FileError {
    fn from(_: Shutdown) -> Self {
        TaskErrorDetail::Shutdown.into()
    }
}

impl From<ObjectParseError> for FileErrorDetail {
    fn from(value: ObjectParseError) -> Self {
        Self::Task(value.into())
    }
}

impl From<SingleHeaderError> for FileErrorDetail {
    fn from(err: SingleHeaderError) -> Self {
        Self::Task(err.into())
    }
}

impl From<TaskErrorDetail> for FileErrorDetail {
    fn from(err: TaskErrorDetail) -> Self {
        Self::Task(err)
    }
}

impl From<TaskError> for FileError {
    fn from(err: TaskError) -> Self {
        Self(FileErrorDetail::Task(err.0))
    }
}

/// How an OPEN request opens a file
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OpenMode {
    /// Open an existing file for reading
    Read,
    /// Open the file for writing, truncating an existing file to length 0
    Write,
    /// Open the file for writing, appending to the end of an existing file
    Append,
}

impl From<OpenMode> for FileMode {
    fn from(mode: OpenMode) -> Self {
        match mode {
            OpenMode::Read => Self::Read,
            OpenMode::Write => Self::Write,
            OpenMode::Append => Self::Append,
        }
    }
}

/// A mode that opens a file, or the error a request to open a file in another fails with, which
/// is the error of a request that can't be encoded
impl TryFrom<FileMode> for OpenMode {
    type Error = FileError;

    fn try_from(mode: FileMode) -> Result<Self, FileError> {
        match mode {
            FileMode::Read => Ok(Self::Read),
            FileMode::Write => Ok(Self::Write),
            FileMode::Append => Ok(Self::Append),
            FileMode::Null | FileMode::Reserved(_) => Err(FileError::from(
                TaskErrorDetail::BadEncoding(BadEncoding::FileMode(mode)),
            )),
        }
    }
}

/// Mode used when opening files
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FileMode {
    /// Code used for non-open command requests
    Null,
    /// Specifies that an existing file is to be opened for reading
    Read,
    /// Specifies that the file is to be opened for writing, truncating any existing file to length 0
    Write,
    /// Specifies that the file is to be opened for writing, appending to the end of the file
    Append,
    /// Used to capture reserved values
    Reserved(u16),
}

impl FileMode {
    pub(crate) fn new(value: u16) -> Self {
        match value {
            0 => Self::Null,
            1 => Self::Read,
            2 => Self::Write,
            3 => Self::Append,
            _ => Self::Reserved(value),
        }
    }

    pub(crate) fn to_u16(self) -> u16 {
        match self {
            Self::Null => 0,
            Self::Read => 1,
            Self::Write => 2,
            Self::Append => 3,
            Self::Reserved(x) => x,
        }
    }
}

/// Describes whether a file operation should continue (No) or abort (Yes)
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum FileAction {
    /// Abort the operation
    Abort,
    /// Continue the operation
    #[default]
    Continue,
}

impl FileAction {
    pub(crate) fn is_abort(self) -> bool {
        match self {
            Self::Abort => true,
            Self::Continue => false,
        }
    }
}

/// Callbacks for reading a file
///
/// The reader is told how the read ends exactly once: [`Self::completed`] or [`Self::aborted`].
pub trait FileReader {
    /// Called when the file is successfully opened
    ///
    /// May optionally abort the operation
    fn opened(&mut self, size: u32) -> FileAction;

    /// Called when the next block is received
    ///
    /// Returning [`FileAction::Abort`] will abort the transfer. This allows the application abort
    /// on internal errors like being or by user request.
    ///
    /// It can be written as an `async fn`. The master awaits it before it requests the next
    /// block, and waits for nothing else meanwhile. Don't await a request on the same master
    /// from it: the master reads its request queue only after the callback completes, so such a
    /// request never completes.
    fn block_received(&mut self, block_num: u32, data: &[u8]) -> impl Future<Output = FileAction>;

    /// Called when the transfer is aborted before completion due to an error or user request
    ///
    /// This can run while the master is shutting down, so it must not wait for another
    /// unfinished request on the same channel.
    fn aborted(&mut self, err: FileError);

    /// Called when the transfer completes successfully
    fn completed(&mut self);
}

/// Authentication key used when opening a file
#[derive(Copy, Clone)]
pub struct AuthKey(u32);

impl Debug for AuthKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("AuthKey").finish_non_exhaustive()
    }
}

impl From<AuthKey> for u32 {
    fn from(value: AuthKey) -> Self {
        value.0
    }
}

impl AuthKey {
    /// Construct from a raw u32
    pub fn new(value: u32) -> Self {
        Self(value)
    }

    /// The default authentication key (0)
    pub fn none() -> Self {
        Self(0)
    }
}

/// File handle assigned by the outstation
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FileHandle(u32);

impl From<FileHandle> for u32 {
    fn from(value: FileHandle) -> Self {
        value.0
    }
}

impl FileHandle {
    /// Construct from a raw value
    pub const fn new(value: u32) -> Self {
        Self(value)
    }
}

/// Block number used in file read/write operations
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockNumber(u32);

/// Error returned when a block cannot be incremented: it is the last block, or its number is
/// [`BlockNumber::MAX_VALUE`]
#[non_exhaustive]
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "File block is the last block, or its number is the maximum of {}, and it cannot be incremented",
    BlockNumber::MAX_VALUE
)]
pub struct FailedBlockIncrement;

impl BlockNumber {
    const TOP_BIT: u32 = 0x80_00_00_00;

    /// Maximum possible block number
    pub const MAX_VALUE: u32 = !Self::TOP_BIT;

    /// Check if this is the last block
    pub fn is_last(self) -> bool {
        (self.0 & Self::TOP_BIT) != 0
    }

    /// Set the top bit to indicate this is the last block
    pub fn set_last(&mut self) {
        self.0 |= Self::TOP_BIT;
    }

    /// Try to increment the block number, which fails, leaving it unchanged, for the last block,
    /// which no block follows, and for a block whose number is [`BlockNumber::MAX_VALUE`]
    pub fn increment(&mut self) -> Result<(), FailedBlockIncrement> {
        if self.is_last() {
            return Err(FailedBlockIncrement);
        }
        self.0 = self
            .number()
            .checked_add(1)
            .filter(|x| *x <= Self::MAX_VALUE)
            .ok_or(FailedBlockIncrement)?;
        Ok(())
    }

    /// The block number whose wire value is `raw`, including its last-block bit
    pub const fn from_raw(raw: u32) -> BlockNumber {
        Self(raw)
    }

    /// The block's number, without its last-block bit
    pub fn number(self) -> u32 {
        // The maximum value is also a mask for the bottom bits
        self.0 & Self::MAX_VALUE
    }

    pub(crate) fn wire_value(self) -> u32 {
        self.0
    }
}

/// The result of opening a file on the outstation
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OpenFile {
    /// The handle assigned to the file by the outstation
    ///
    /// This must be used in subsequent requests to manipulate the file
    pub file_handle: FileHandle,
    /// Size of the file returned by the outstation
    pub file_size: u32,
    /// Maximum block size returned by the outstation
    ///
    /// The master must respect this parameter when writing data to a file or
    /// the transfer may not succeed
    pub max_block_size: u16,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_status_accessor_returns_status_only_for_bad_status() {
        let status_err: FileError = FileErrorDetail::BadStatus(FileStatus::FileNotFound).into();
        assert_eq!(status_err.file_status(), Some(FileStatus::FileNotFound));

        let task_err: FileError = TaskErrorDetail::ResponseTimeout.into();
        assert_eq!(task_err.file_status(), None);

        let wrong_handle: FileError = FileErrorDetail::WrongHandle.into();
        assert_eq!(wrong_handle.file_status(), None);
    }

    // catches an increment that stops short of the maximum, or that wraps past it
    #[test]
    fn block_number_increments_to_the_maximum_and_no_further() {
        let mut block = BlockNumber(0x7FFF_FFFE);

        block.increment().unwrap();
        assert_eq!(block.number(), BlockNumber::MAX_VALUE);
        assert!(!block.is_last());

        // past the maximum it fails and keeps its value
        assert_eq!(block.increment(), Err(FailedBlockIncrement));
        assert_eq!(block, BlockNumber(BlockNumber::MAX_VALUE));
    }

    // catches an increment past the last block, which no block follows
    #[test]
    fn the_last_block_does_not_increment() {
        let mut block = BlockNumber(3);
        block.set_last();

        assert_eq!(block.increment(), Err(FailedBlockIncrement));
        assert_eq!(block.number(), 3);
        assert!(block.is_last());
    }

    // catches the write or append code parsed as a reserved mode, or as another mode
    #[test]
    fn file_mode_parses_the_write_and_append_codes() {
        assert_eq!(FileMode::new(2), FileMode::Write);
        assert_eq!(FileMode::new(3), FileMode::Append);
    }
}
