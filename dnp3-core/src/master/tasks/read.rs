// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::master::completion::{Complete, Completions};
use crate::master::error::{TaskError, TaskErrorDetail};
use crate::master::request::ReadRequest;
use crate::master::tasks::{ReadTask, Task, TaskSink};
use crate::master::MasterApplication;
use alloc::boxed::Box;

/// A read the user requested, whose measurements go to its own reader if it has one, and whose
/// result goes to `done`
pub(crate) struct SingleReadTask<R, D> {
    request: ReadRequest,
    pub(crate) custom_handler: Option<Box<R>>,
    done: D,
}

impl<A: MasterApplication, S: Completions> From<SingleReadTask<A::RequestReader, TaskSink<S>>>
    for Task<A, S>
{
    fn from(value: SingleReadTask<A::RequestReader, TaskSink<S>>) -> Self {
        ReadTask::SingleRead(value).wrap()
    }
}

impl<R, D: Complete<Result<(), TaskError>>> SingleReadTask<R, D> {
    pub(crate) fn new(request: ReadRequest, done: D) -> Self {
        Self {
            request,
            custom_handler: None,
            done,
        }
    }

    pub(crate) fn new_with_custom_handler(
        request: ReadRequest,
        custom_handler: Box<R>,
        done: D,
    ) -> Self {
        Self {
            request,
            custom_handler: Some(custom_handler),
            done,
        }
    }

    pub(crate) fn format(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        self.request.format(writer)
    }

    pub(crate) fn on_task_error(self, err: TaskErrorDetail) {
        self.done.complete(Err(err.into()))
    }

    pub(crate) fn on_complete(self) {
        self.done.complete(Ok(()))
    }
}
