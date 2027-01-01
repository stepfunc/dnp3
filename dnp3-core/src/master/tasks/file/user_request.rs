// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::master::completion::Completions;
use crate::master::tasks::OneShot;
use crate::master::tasks::file::authenticate::AuthFileRequest;
use crate::master::tasks::file::close::CloseFileRequest;
use crate::master::tasks::file::get_info::GetFileInfoRequest;
use crate::master::tasks::file::read::FileReadTask;
use crate::master::tasks::file::write_block::WriteBlockRequest;
use crate::master::{
    AuthKey, BlockNumber, FileCredentials, FileError, FileHandle, FileInfo, FileReadConfig,
    MasterApplication, OpenFile, OpenFileRequest, UserRequest,
};

/// Requests that transfer files
#[cfg_attr(docsrs, doc(cfg(feature = "file-transfer")))]
impl<A: MasterApplication, S: Completions> UserRequest<A, S> {
    /// Get the key that authenticates `credentials`, for opening files
    pub fn get_file_auth_key(
        credentials: FileCredentials,
        done: S::Sink<Result<AuthKey, FileError>>,
    ) -> Self {
        Self::new(OneShot::new(AuthFileRequest { credentials }, done))
    }

    /// Open a file
    pub fn open_file(request: OpenFileRequest, done: S::Sink<Result<OpenFile, FileError>>) -> Self {
        Self::new(OneShot::new(request, done))
    }

    /// Write `block_data` as block `block_number` of the open file `handle`
    ///
    /// If the outstation answers with an error status, [`FileErrorKind::BadStatus`], it has closed
    /// the file and the file's contents are undefined: don't write more blocks to it or close it.
    /// After any other failure the file may still be open, and [`Self::close_file`] releases it.
    ///
    /// [`FileErrorKind::BadStatus`]: crate::master::FileErrorKind::BadStatus
    pub fn write_file_block(
        handle: FileHandle,
        block_number: BlockNumber,
        block_data: Vec<u8>,
        done: S::Sink<Result<(), FileError>>,
    ) -> Self {
        let request = WriteBlockRequest {
            handle,
            block_number,
            block_data,
        };
        Self::new(OneShot::new(request, done))
    }

    /// Close the open file `handle`
    pub fn close_file(handle: FileHandle, done: S::Sink<Result<(), FileError>>) -> Self {
        Self::new(OneShot::new(CloseFileRequest { handle }, done))
    }

    /// Get the information of the file at `file_path`
    pub fn get_file_info(file_path: String, done: S::Sink<Result<FileInfo, FileError>>) -> Self {
        Self::new(OneShot::new(GetFileInfoRequest::new(file_path), done))
    }

    /// Read the file at `path` into `reader`, which is told exactly once how the read ended
    pub fn read_file<B: Into<Box<A::FileReader>>>(
        path: String,
        config: FileReadConfig,
        credentials: Option<FileCredentials>,
        reader: B,
    ) -> Self {
        Self::new(FileReadTask::file(path, config, reader.into(), credentials))
    }

    /// Read the listing of the directory at `path` and report it to `done`
    pub fn read_directory(
        path: String,
        config: FileReadConfig,
        credentials: Option<FileCredentials>,
        done: S::Sink<Result<Vec<FileInfo>, FileError>>,
    ) -> Self {
        Self::new(FileReadTask::directory(path, config, done, credentials))
    }
}
