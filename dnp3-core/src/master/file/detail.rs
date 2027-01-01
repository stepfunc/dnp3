// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::response::parse::SingleHeaderError;
use crate::app::{FileStatus, ObjectParseError};
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorKind;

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
    /// Received a block longer than the requested block size, or an empty block that isn't the last
    #[error("bad block size")]
    BadBlockSize,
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

impl FileErrorDetail {
    pub(super) fn kind(self) -> FileErrorKind {
        match self {
            FileErrorDetail::BadStatus(status) => FileErrorKind::BadStatus(status),
            FileErrorDetail::WrongHandle => FileErrorKind::WrongHandle,
            FileErrorDetail::NoPermission => FileErrorKind::NoPermission,
            FileErrorDetail::BadBlockNum => FileErrorKind::BadBlockNum,
            FileErrorDetail::BadBlockSize => FileErrorKind::BadBlockSize,
            FileErrorDetail::AbortByUser => FileErrorKind::AbortByUser,
            FileErrorDetail::MaxLengthExceeded => FileErrorKind::MaxLengthExceeded,
            FileErrorDetail::Task(err) => FileErrorKind::Task(err.kind()),
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::master::FileError;

    // what tests write as `.into()`; production code goes through the detail types
    impl From<ObjectParseError> for FileError {
        fn from(err: ObjectParseError) -> Self {
            Self(err.into())
        }
    }
}
