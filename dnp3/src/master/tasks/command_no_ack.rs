// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::app::FunctionCode;
use crate::master::error::{TaskError, TaskErrorKind};
use crate::master::promise::Promise;
use crate::master::request::CommandHeaders;
use crate::master::tasks::{RequestWriter, Task};
use crate::master::MasterApplication;

/// Command sent with `DIRECT_OPERATE_NO_ACK`, which the outstation never responds to
pub(crate) struct CommandNoAckTask {
    headers: CommandHeaders,
    promise: Promise<Result<(), TaskError>>,
}

impl<A: MasterApplication> From<CommandNoAckTask> for Task<A> {
    fn from(value: CommandNoAckTask) -> Self {
        Task::NoResponse(value)
    }
}

impl RequestWriter for CommandNoAckTask {
    fn function(&self) -> FunctionCode {
        self.function()
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorKind> {
        self.headers.write(writer)
    }
}

impl CommandNoAckTask {
    pub(crate) fn new(headers: CommandHeaders, promise: Promise<Result<(), TaskError>>) -> Self {
        Self { headers, promise }
    }

    pub(crate) fn function(&self) -> FunctionCode {
        FunctionCode::DirectOperateNoResponse
    }

    pub(crate) fn on_task_error(self, err: TaskErrorKind) {
        self.promise.complete(Err(err.into()))
    }

    /// The request was written to the transport, which is all that can be known
    pub(crate) fn complete(self) {
        self.promise.complete(Ok(()))
    }
}
