// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::{ffi, FileInfoIterator};
use dnp3::app::Shutdown;
use dnp3::master::FileErrorKind;
use dnp3::master::*;
use std::ffi::CString;
use std::time::Duration;

impl<T> sfio_promise::FutureType<Result<T, TaskError>> for ffi::EmptyResponseCallback {
    fn on_drop() -> Result<T, TaskError> {
        Err(Shutdown::default().into())
    }

    fn complete(self, result: Result<T, TaskError>) {
        match result {
            Ok(_) => {
                self.on_complete(ffi::Nothing::Nothing);
            }
            Err(err) => {
                self.on_failure(err.into());
            }
        }
    }
}

impl sfio_promise::FutureType<Result<AuthKey, FileError>> for ffi::FileAuthCallback {
    fn on_drop() -> Result<AuthKey, FileError> {
        Err(Shutdown::default().into())
    }

    fn complete(self, result: Result<AuthKey, FileError>) {
        match result {
            Ok(x) => self.on_complete(x.into()),
            Err(err) => self.on_failure(err.into()),
        }
    }
}

impl sfio_promise::FutureType<Result<OpenFile, FileError>> for ffi::FileOpenCallback {
    fn on_drop() -> Result<OpenFile, FileError> {
        Err(Shutdown::default().into())
    }

    fn complete(self, result: Result<OpenFile, FileError>) {
        match result {
            Ok(x) => self.on_complete(x.into()),
            Err(err) => self.on_failure(err.into()),
        }
    }
}

impl sfio_promise::FutureType<Result<(), FileError>> for ffi::FileOperationCallback {
    fn on_drop() -> Result<(), FileError> {
        Err(Shutdown::default().into())
    }

    fn complete(self, result: Result<(), FileError>) {
        match result {
            Ok(()) => self.on_complete(ffi::Nothing::Nothing),
            Err(err) => self.on_failure(err.into()),
        }
    }
}

/// A read with a handler of its own gets the handler back when it succeeds, which the bindings
/// drop
impl<T> sfio_promise::FutureType<Result<T, TaskError>> for crate::ffi::ReadTaskCallback {
    fn on_drop() -> Result<T, TaskError> {
        Err(Shutdown::default().into())
    }

    fn complete(self, result: Result<T, TaskError>) {
        match result {
            Ok(_) => {
                self.on_complete(crate::ffi::Nothing::Nothing);
            }
            Err(err) => {
                self.on_failure(err.into());
            }
        }
    }
}

impl sfio_promise::FutureType<Result<(), CommandError>> for crate::ffi::CommandTaskCallback {
    fn on_drop() -> Result<(), CommandError> {
        Err(Shutdown::default().into())
    }

    fn complete(self, result: Result<(), CommandError>) {
        match result {
            Ok(_) => {
                self.on_complete(crate::ffi::Nothing::Nothing);
            }
            Err(err) => {
                self.on_failure(err.into());
            }
        }
    }
}

impl sfio_promise::FutureType<Result<(), TimeSyncError>> for crate::ffi::TimeSyncTaskCallback {
    fn on_drop() -> Result<(), TimeSyncError> {
        Err(Shutdown::default().into())
    }

    fn complete(self, result: Result<(), TimeSyncError>) {
        match result {
            Ok(_) => {
                self.on_complete(crate::ffi::Nothing::Nothing);
            }
            Err(err) => {
                self.on_failure(err.into());
            }
        }
    }
}

impl sfio_promise::FutureType<Result<Duration, TaskError>> for crate::ffi::RestartTaskCallback {
    fn on_drop() -> Result<Duration, TaskError> {
        Err(Shutdown::default().into())
    }

    fn complete(self, result: Result<Duration, TaskError>) {
        match result {
            Ok(x) => {
                self.on_complete(x);
            }
            Err(err) => {
                self.on_failure(err.into());
            }
        }
    }
}

impl sfio_promise::FutureType<Result<(), TaskError>> for crate::ffi::LinkStatusCallback {
    fn on_drop() -> Result<(), TaskError> {
        Err(Shutdown::default().into())
    }

    fn complete(self, result: Result<(), TaskError>) {
        match result {
            Ok(()) => {
                self.on_complete(crate::ffi::Nothing::Nothing);
            }
            Err(err) => {
                self.on_failure(err.into());
            }
        }
    }
}

impl sfio_promise::FutureType<Result<FileInfo, FileError>> for crate::ffi::FileInfoCallback {
    fn on_drop() -> Result<FileInfo, FileError> {
        Err(Shutdown::default().into())
    }

    fn complete(self, result: Result<FileInfo, FileError>) {
        match result {
            Ok(info) => {
                // this stays valid for the duration of the completion callback allowing
                // the C string to be copied
                let Ok(name) = CString::new(info.name) else {
                    tracing::warn!("File name contains a NUL and can't be passed as a C string");
                    self.on_failure(ffi::FileError::BadResponse);
                    return;
                };
                let info = ffi::FileInfoFields {
                    file_name: &name,
                    file_type: info.file_type.into(),
                    size: info.size,
                    time_created: info.time_created.raw_value(),
                    permissions: info.permissions.into(),
                };
                self.on_complete(info.into());
            }
            Err(err) => {
                self.on_failure(err.into());
            }
        }
    }
}

impl sfio_promise::FutureType<Result<Vec<FileInfo>, FileError>>
    for crate::ffi::ReadDirectoryCallback
{
    fn on_drop() -> Result<Vec<FileInfo>, FileError> {
        Err(Shutdown::default().into())
    }

    fn complete(self, result: Result<Vec<FileInfo>, FileError>) {
        match result {
            Ok(items) => match FileInfoIterator::new(items) {
                Some(mut iter) => {
                    self.on_complete(&mut iter);
                }
                None => {
                    tracing::warn!(
                        "Directory entry name contains a NUL and can't be passed as a C string"
                    );
                    self.on_failure(ffi::FileError::BadResponse);
                }
            },
            Err(err) => {
                self.on_failure(err.into());
            }
        }
    }
}

impl From<dnp3::app::FileType> for ffi::FileType {
    fn from(value: dnp3::app::FileType) -> Self {
        match value {
            dnp3::app::FileType::Directory => Self::Directory,
            dnp3::app::FileType::File => Self::Simple,
            dnp3::app::FileType::Other(_) => Self::Other,
        }
    }
}

impl From<dnp3::app::Permissions> for ffi::Permissions {
    fn from(value: dnp3::app::Permissions) -> Self {
        Self {
            world: value.world.into(),
            group: value.world.into(),
            owner: value.group.into(),
        }
    }
}

impl From<dnp3::app::PermissionSet> for ffi::PermissionSet {
    fn from(value: dnp3::app::PermissionSet) -> Self {
        Self {
            execute: value.execute,
            write: value.write,
            read: value.read,
        }
    }
}

impl From<FileError> for ffi::FileError {
    fn from(value: FileError) -> Self {
        match value.kind() {
            FileErrorKind::BadStatus(_) => ffi::FileError::BadStatus,
            FileErrorKind::NoPermission => ffi::FileError::NoPermission,
            FileErrorKind::BadBlockNum => ffi::FileError::BadBlockNum,
            FileErrorKind::BadBlockSize => ffi::FileError::BadBlockSize,
            FileErrorKind::AbortByUser => ffi::FileError::AbortByUser,
            FileErrorKind::MaxLengthExceeded => ffi::FileError::MaxLengthExceeded,
            FileErrorKind::Task(x) => x.into(),
            FileErrorKind::WrongHandle => ffi::FileError::WrongHandle,
            // a kind added before the bindings have a value for it
            _ => ffi::FileError::NoConnection,
        }
    }
}

impl From<OpenFile> for ffi::OpenFile {
    fn from(value: OpenFile) -> Self {
        Self {
            file_handle: value.file_handle.into(),
            file_size: value.file_size,
            max_block_size: value.max_block_size,
        }
    }
}
