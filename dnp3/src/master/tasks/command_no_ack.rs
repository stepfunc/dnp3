// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::app::FunctionCode;
use crate::master::completion::{Complete, Completions};
use crate::master::error::{TaskError, TaskErrorDetail};
use crate::master::request::CommandHeaders;
use crate::master::tasks::{RequestWriter, Task, TaskSink};
use crate::master::MasterApplication;

/// Command sent with `DIRECT_OPERATE_NO_ACK`, which the outstation never responds to, whose result
/// goes to `done`
pub(crate) struct CommandNoAckTask<D> {
    headers: CommandHeaders,
    done: D,
}

impl<A: MasterApplication, S: Completions> From<CommandNoAckTask<TaskSink<S>>> for Task<A, S> {
    fn from(value: CommandNoAckTask<TaskSink<S>>) -> Self {
        Task::NoResponse(value)
    }
}

impl<D> RequestWriter for CommandNoAckTask<D> {
    fn function(&self) -> FunctionCode {
        self.function()
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        self.headers.write(writer)
    }
}

impl<D> CommandNoAckTask<D> {
    pub(crate) fn function(&self) -> FunctionCode {
        FunctionCode::DirectOperateNoResponse
    }
}

impl<D: Complete<Result<(), TaskError>>> CommandNoAckTask<D> {
    pub(crate) fn new(headers: CommandHeaders, done: D) -> Self {
        Self { headers, done }
    }

    pub(crate) fn on_task_error(self, err: TaskErrorDetail) {
        self.done.complete(Err(err.into()))
    }

    /// The request was written to the transport, which is all that can be known
    pub(crate) fn complete(self) {
        self.done.complete(Ok(()))
    }
}
