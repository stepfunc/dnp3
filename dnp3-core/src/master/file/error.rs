// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{FileStatus, Shutdown};
use crate::master::TaskErrorKind;
use crate::master::error::{TaskError, TaskErrorDetail};
use crate::master::file::FileErrorDetail;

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
    /// A block arrived longer than the block size the master requested, or empty without being
    /// the last block
    BadBlockSize,
    /// The user aborted the transfer
    AbortByUser,
    /// The file exceeded the maximum length configured
    MaxLengthExceeded,
    /// The file handle the outstation returned doesn't match the request
    WrongHandle,
    /// The task failed
    Task(TaskErrorKind),
}

impl FileError {
    /// What kind of error this is
    pub fn kind(&self) -> FileErrorKind {
        self.0.kind()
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

impl From<Shutdown> for FileError {
    fn from(_: Shutdown) -> Self {
        TaskErrorDetail::Shutdown.into()
    }
}

impl From<TaskError> for FileError {
    fn from(err: TaskError) -> Self {
        Self(FileErrorDetail::Task(err.0))
    }
}
