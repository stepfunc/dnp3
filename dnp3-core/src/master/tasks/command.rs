// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::FunctionCode;
use crate::app::format::write::HeaderWriter;
use crate::app::response::parse::Response;
use crate::master::completion::{Complete, Completions};
use crate::master::error::{
    CommandError, CommandErrorDetail, CommandResponseError, TaskErrorDetail,
};
use crate::master::request::*;
use crate::master::tasks::{NonReadTask, ResponseTask, SolicitedTask, Step, Task};
use crate::master::{MasterApplication, TaskType};

enum State {
    Select,
    Operate,
    DirectOperate,
}

/// A command, whose result goes to `done`
pub(crate) struct CommandTask<D> {
    state: State,
    headers: CommandHeaders,
    done: D,
}

impl<A: MasterApplication, S: Completions> From<CommandTask<S::Sink<Result<(), CommandError>>>>
    for Task<A, S>
{
    fn from(value: CommandTask<S::Sink<Result<(), CommandError>>>) -> Self {
        Task::Solicited(SolicitedTask::NonRead(NonReadTask::Command(value)))
    }
}

impl CommandMode {
    fn to_state(self) -> State {
        match self {
            CommandMode::DirectOperate => State::DirectOperate,
            CommandMode::SelectBeforeOperate => State::Select,
        }
    }
}

impl<D> CommandTask<D> {
    pub(crate) fn from_mode(mode: CommandMode, headers: CommandHeaders, done: D) -> Self {
        Self {
            state: mode.to_state(),
            headers,
            done,
        }
    }

    /// Check that the response echoes the controls, each with a status of success, and step from
    /// SELECT to OPERATE
    pub(crate) fn step(&mut self, response: Response<'_>) -> Result<Step<()>, CommandErrorDetail> {
        let headers = response
            .objects
            .map_err(TaskErrorDetail::MalformedResponse)?;

        self.headers.compare(headers).inspect_err(|err| {
            if let CommandResponseError::BadStatus(_) = err {
                warn!("{err}");
            }
        })?;

        match self.state {
            State::Select => {
                self.state = State::Operate;
                Ok(Step::Next)
            }
            State::Operate | State::DirectOperate => Ok(Step::Done(())),
        }
    }
}

impl<D: Complete<Result<(), CommandError>>> ResponseTask for CommandTask<D> {
    type Output = ();
    type Error = CommandErrorDetail;

    fn function(&self) -> FunctionCode {
        match self.state {
            State::DirectOperate => FunctionCode::DirectOperate,
            State::Select => FunctionCode::Select,
            State::Operate => FunctionCode::Operate,
        }
    }

    fn task_type(&self) -> TaskType {
        TaskType::Command
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        self.headers.write(writer)
    }

    fn complete(self, result: Result<(), CommandErrorDetail>) {
        self.done.complete(result.map_err(Into::into))
    }
}
