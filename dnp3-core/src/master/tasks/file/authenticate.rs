// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::FunctionCode;
use crate::app::format::write::HeaderWriter;
use crate::app::response::parse::Response;
use crate::master::MasterApplication;
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::tasks::file::FileTask;
use crate::master::tasks::{NonReadTask, OneShotRequest, OneShotTask};
use crate::master::{AuthKey, FileCredentials, TaskType};

pub(crate) struct AuthFileRequest {
    pub(crate) credentials: FileCredentials,
}

impl OneShotRequest for AuthFileRequest {
    type Output = AuthKey;
    type Error = FileErrorDetail;

    fn function(&self) -> FunctionCode {
        FunctionCode::AuthenticateFile
    }

    fn task_type(&self) -> TaskType {
        TaskType::FileAuth
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        Ok(super::write_auth(&self.credentials, writer)?)
    }

    fn parse(&self, response: Response<'_>) -> Result<AuthKey, FileErrorDetail> {
        super::parse_auth_response(response.get_only_object_header()?)
    }

    fn wrap<A: MasterApplication, S: Completions>(task: OneShotTask<Self, S>) -> NonReadTask<A, S> {
        FileTask::Auth(task).into()
    }
}
