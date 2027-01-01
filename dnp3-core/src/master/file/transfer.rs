// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What only a program that transfers files uses

use alloc::string::String;
use core::fmt::Debug;

use crate::app::Timestamp;
use crate::app::file::{FileMode, FileType, Permissions};
use crate::master::file::FileAction;

/// Credentials for obtaining a file authorization token from the outstation
#[derive(Clone)]
pub struct FileCredentials {
    pub(crate) user_name: String,
    pub(crate) password: String,
}

impl FileCredentials {
    /// Credentials from a user name and password
    pub fn new<U: Into<String>, P: Into<String>>(user_name: U, password: P) -> Self {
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
#[derive(Clone, Debug)]
pub struct FileInfo {
    /// Name of the file or directory, as the outstation returned it: for a request about one file,
    /// it may differ from the name requested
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

    /// A configuration with the largest block size, and no size limit for a file or 2048 bytes
    /// for a directory listing
    pub fn new() -> Self {
        Self {
            max_block_size: u16::MAX,
            max_file_size: None,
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
    ///
    /// A read fails with [`BadBlockSize`](crate::master::FileErrorKind::BadBlockSize) when the
    /// outstation sends a block longer than this, or an empty block that isn't the last.
    #[must_use]
    pub fn max_block_size(self, value: u16) -> Self {
        Self {
            max_block_size: value,
            ..self
        }
    }

    /// Maximum number of bytes a file or directory read accepts
    ///
    /// It replaces both defaults: no limit for a file, and 2048 bytes for a directory listing. It
    /// counts the bytes received, not the size the outstation reports when the file is opened.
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

/// How an OPEN request opens a file for writing
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OpenMode {
    /// Create the file, or truncate an existing one to length 0
    Write,
    /// Append to the end of an existing file, or create it
    Append,
}

impl OpenMode {
    /// The mode's code in an OPEN request
    pub(crate) fn file_mode(self) -> FileMode {
        match self {
            Self::Write => FileMode::Write,
            Self::Append => FileMode::Append,
        }
    }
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

    /// Increment the block number, or fail, leaving it unchanged, if it's the last block or its
    /// number is [`BlockNumber::MAX_VALUE`]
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
    /// The handle assigned to the file by the outstation, for the requests that follow
    pub file_handle: FileHandle,
    /// Size of the file returned by the outstation
    pub file_size: u32,
    /// Maximum block size returned by the outstation, which blocks written to the file must not
    /// exceed
    pub max_block_size: u16,
}

impl FileAction {
    pub(crate) fn is_abort(self) -> bool {
        match self {
            Self::Abort => true,
            Self::Continue => false,
        }
    }
}

/// The file size that says it's unknown (IEEE 1815-2012 A.27.3)
const UNKNOWN_FILE_SIZE: u32 = 0xFFFF_FFFF;

/// A request to open a file on the outstation to write or append to it
#[derive(Clone, Debug)]
pub struct OpenFileRequest {
    pub(crate) file_name: String,
    pub(crate) auth_key: AuthKey,
    pub(crate) file_size: u32,
    pub(crate) time_created: Timestamp,
    pub(crate) file_mode: OpenMode,
    pub(crate) permissions: Permissions,
    pub(crate) max_block_size: u16,
}

impl OpenFileRequest {
    /// Open the file `file_name` in `file_mode`, and give it `permissions`
    ///
    /// The permissions replace those of an existing file, even when appending. Without any, the
    /// outstation may refuse the request, or leave a file that nobody can access. Give world, group
    /// and owner the same ones ([`Permissions::same`]), unless the outstation says that it supports
    /// different ones.
    ///
    /// By default the request has no authentication key, says that how much will be written and when
    /// the file was created are unknown, and allows blocks of any size.
    pub fn new<N: Into<String>>(
        file_name: N,
        file_mode: OpenMode,
        permissions: Permissions,
    ) -> Self {
        Self {
            file_name: file_name.into(),
            auth_key: AuthKey::none(),
            file_size: UNKNOWN_FILE_SIZE,
            time_created: Timestamp::zero(),
            file_mode,
            permissions,
            max_block_size: u16::MAX,
        }
    }

    /// Authenticate with `value`, a key from an authentication request, which is good for one use
    #[must_use]
    pub fn auth_key(self, value: AuthKey) -> Self {
        Self {
            auth_key: value,
            ..self
        }
    }

    /// The total number of bytes that will be written
    ///
    /// Set it if you know it: an outstation may refuse an unknown size. It may also fail a
    /// transfer that writes more than this.
    #[must_use]
    pub fn file_size(self, value: u32) -> Self {
        Self {
            file_size: value,
            ..self
        }
    }

    /// When the file was created or last modified, which the outstation gives the file
    ///
    /// Set it if you know it, usually to the current time, for new or appended contents. It replaces
    /// the time of an existing file, even when appending, and so does the default, a time of 0, which
    /// means unknown.
    #[must_use]
    pub fn time_created(self, value: Timestamp) -> Self {
        Self {
            time_created: value,
            ..self
        }
    }

    /// The largest block size to use, which the outstation may lower
    ///
    /// A block and its 16 bytes of headers must also fit the master's transmit buffer
    /// ([`MasterConfig::tx_buffer_size`](crate::master::MasterConfig::tx_buffer_size)): 2032 bytes
    /// with the default buffer.
    #[must_use]
    pub fn max_block_size(self, value: u16) -> Self {
        Self {
            max_block_size: value,
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
