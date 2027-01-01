// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::app::response::parse::Response;
use crate::app::{FunctionCode, Group70Var3, Permissions, Timestamp};
use crate::master::MasterApplication;
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::tasks::file::FileTask;
use crate::master::tasks::{NonReadTask, OneShotRequest, OneShotTask};
use crate::master::{AuthKey, OpenFile, OpenMode, TaskType};
use alloc::string::String;

/// The file size that says it's unknown (IEEE 1815-2012 A.27.3)
const UNKNOWN_FILE_SIZE: u32 = 0xFFFF_FFFF;

/// A request to open a file on the outstation to write or append to it
#[derive(Clone, Debug)]
pub struct OpenFileRequest {
    file_name: String,
    auth_key: AuthKey,
    file_size: u32,
    time_created: Timestamp,
    file_mode: OpenMode,
    permissions: Permissions,
    max_block_size: u16,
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

impl OneShotRequest for OpenFileRequest {
    type Output = OpenFile;
    type Error = FileErrorDetail;

    fn function(&self) -> FunctionCode {
        FunctionCode::OpenFile
    }

    fn task_type(&self) -> TaskType {
        TaskType::FileOpen
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        Ok(writer.write_free_format(&Group70Var3 {
            time_of_creation: self.time_created,
            permissions: self.permissions,
            auth_key: self.auth_key.into(),
            file_size: self.file_size,
            mode: self.file_mode.file_mode(),
            max_block_size: self.max_block_size,
            request_id: super::REQUEST_ID,
            file_name: &self.file_name,
        })?)
    }

    fn parse(&self, response: Response<'_>) -> Result<OpenFile, FileErrorDetail> {
        super::parse_open_response(response.get_only_object_header()?)
    }

    fn wrap<A: MasterApplication, S: Completions>(task: OneShotTask<Self, S>) -> NonReadTask<A, S> {
        FileTask::Open(task).into()
    }
}
