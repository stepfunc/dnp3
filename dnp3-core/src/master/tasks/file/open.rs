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
use crate::master::{AuthKey, FileMode, OpenFile, OpenMode, TaskType};
use alloc::string::String;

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
    /// Open the file `file_name` in `file_mode`, without an authentication key, creating it, if
    /// the mode creates one, with no permissions and a size of 0, and accepting the largest block
    /// size the outstation offers
    pub fn new(file_name: String, file_mode: OpenMode) -> Self {
        Self {
            file_name,
            auth_key: AuthKey::none(),
            file_size: 0,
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

    /// The size of a file the request creates
    #[must_use]
    pub fn file_size(self, value: u32) -> Self {
        Self {
            file_size: value,
            ..self
        }
    }

    /// The permissions of a file the request creates
    #[must_use]
    pub fn permissions(self, value: Permissions) -> Self {
        Self {
            permissions: value,
            ..self
        }
    }

    /// The largest block size to use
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
            FileMode::from(self.file_mode),
            self.max_block_size,
            writer,
        )?)
    }

    fn parse(&self, response: Response<'_>) -> Result<OpenFile, FileErrorDetail> {
        super::parse_open_response(response.objects?.get_only_header()?)
    }

    fn wrap<A: MasterApplication, S: Completions>(task: OneShotTask<Self, S>) -> NonReadTask<A, S> {
        NonReadTask::OpenFile(task)
    }
}
