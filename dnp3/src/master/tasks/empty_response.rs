// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::app::parse::parser::Response;
use crate::app::FunctionCode;
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::tasks::{NonReadTask, OneShotRequest, OneShotTask};
use crate::master::MasterApplication;
use crate::master::{Request, TaskType};

/// Any request whose response has no object headers
pub(crate) struct EmptyResponseRequest {
    function: FunctionCode,
    request: Request,
}

impl EmptyResponseRequest {
    pub(crate) fn new(function: FunctionCode, request: Request) -> Self {
        Self { function, request }
    }
}

/// Check that a response has no object headers
pub(crate) fn expect_empty(response: &Response<'_>) -> Result<(), TaskErrorDetail> {
    if response.objects?.is_empty() {
        Ok(())
    } else {
        Err(TaskErrorDetail::UnexpectedResponseHeaders)
    }
}

impl OneShotRequest for EmptyResponseRequest {
    type Output = ();
    type Error = TaskErrorDetail;

    fn function(&self) -> FunctionCode {
        self.function
    }

    fn task_type(&self) -> TaskType {
        TaskType::GenericEmptyResponse(self.function)
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        self.request.write(writer)
    }

    fn parse(&self, response: Response<'_>) -> Result<(), TaskErrorDetail> {
        expect_empty(&response)
    }

    fn wrap<A: MasterApplication, S: Completions>(task: OneShotTask<Self, S>) -> NonReadTask<A, S> {
        NonReadTask::EmptyResponseTask(task)
    }
}
