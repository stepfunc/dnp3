// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::app::response::parse::Response;
use crate::app::{FunctionCode, Group70Var3};
use crate::master::MasterApplication;
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::tasks::file::FileTask;
use crate::master::tasks::{NonReadTask, OneShotRequest, OneShotTask};
use crate::master::{OpenFile, OpenFileRequest, TaskType};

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
