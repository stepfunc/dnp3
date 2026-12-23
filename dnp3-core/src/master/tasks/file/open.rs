// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::app::parse::parser::Response;
use crate::app::{FunctionCode, Permissions};
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::tasks::{NonReadTask, OneShotRequest, OneShotTask};
use crate::master::MasterApplication;
use crate::master::{AuthKey, OpenFile, OpenMode, TaskType};
use alloc::string::String;

/// The file size that says it's unknown (IEEE 1815-2012 A.27.3)
const UNKNOWN_FILE_SIZE: u32 = 0xFFFF_FFFF;

/// A request to open a file on the outstation
#[derive(Clone, Debug)]
pub struct OpenFileRequest {
    file_name: String,
    auth_key: AuthKey,
    file_size: u32,
    file_mode: OpenMode,
    permissions: Permissions,
    max_block_size: u16,
}

impl OpenFileRequest {
    /// Open the file `file_name` in `file_mode`
    ///
    /// By default the request has no authentication key, says that how much will be written is
    /// unknown, and allows blocks of any size. It gives a file opened to write or append no
    /// permissions, so set them with [`Self::permissions`].
    pub fn new<N: Into<String>>(file_name: N, file_mode: OpenMode) -> Self {
        Self {
            file_name: file_name.into(),
            auth_key: AuthKey::none(),
            file_size: match file_mode {
                OpenMode::Read => 0,
                OpenMode::Write | OpenMode::Append => UNKNOWN_FILE_SIZE,
            },
            file_mode,
            permissions: Permissions::default(),
            max_block_size: u16::MAX,
        }
    }

    /// Authenticate with `value`, a key from an authentication request
    #[must_use]
    pub fn auth_key(self, value: AuthKey) -> Self {
        Self {
            auth_key: value,
            ..self
        }
    }

    /// The total number of bytes that will be written to a file opened to write or append
    ///
    /// Set it if you know it: an outstation may refuse an unknown size. It may also fail a
    /// transfer that writes more than this. Leave it unset when reading.
    #[must_use]
    pub fn file_size(self, value: u32) -> Self {
        Self {
            file_size: value,
            ..self
        }
    }

    /// The permissions the outstation gives a file opened to write or append
    ///
    /// They replace those of an existing file, even when appending. Without any, the outstation may
    /// refuse the request, or leave a file that nobody can access. Leave them unset when reading.
    #[must_use]
    pub fn permissions(self, value: Permissions) -> Self {
        Self {
            permissions: value,
            ..self
        }
    }

    /// The largest block size to use, which the outstation may lower
    ///
    /// When writing, a block and its 16 bytes of headers must also fit the master's transmit buffer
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
        Ok(super::write_open(
            &self.file_name,
            self.auth_key,
            self.permissions,
            self.file_size,
            self.file_mode.file_mode(),
            self.max_block_size,
            writer,
        )?)
    }

    fn parse(&self, response: Response<'_>) -> Result<OpenFile, FileErrorDetail> {
        super::parse_open_response(response.get_only_object_header()?)
    }

    fn wrap<A: MasterApplication, S: Completions>(task: OneShotTask<Self, S>) -> NonReadTask<A, S> {
        NonReadTask::OpenFile(task)
    }
}
