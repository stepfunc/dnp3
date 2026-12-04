// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::master::error::{TaskError, TaskErrorKind};
use crate::master::promise::Promise;
use crate::master::request::ReadRequest;
use crate::master::tasks::{ReadTask, Task};
use crate::master::MasterApplication;

/// A read the user requested, whose measurements go to its own reader if it has one
pub(crate) struct SingleReadTask<R> {
    request: ReadRequest,
    pub(crate) custom_handler: Option<Box<R>>,
    promise: Promise<Result<(), TaskError>>,
}

impl<A: MasterApplication> From<SingleReadTask<A::RequestReader>> for Task<A> {
    fn from(value: SingleReadTask<A::RequestReader>) -> Self {
        ReadTask::SingleRead(value).wrap()
    }
}

impl<R> SingleReadTask<R> {
    pub(crate) fn new(request: ReadRequest, promise: Promise<Result<(), TaskError>>) -> Self {
        Self {
            request,
            custom_handler: None,
            promise,
        }
    }

    pub(crate) fn new_with_custom_handler(
        request: ReadRequest,
        custom_handler: R,
        promise: Promise<Result<(), TaskError>>,
    ) -> Self {
        Self {
            request,
            custom_handler: Some(Box::new(custom_handler)),
            promise,
        }
    }

    pub(crate) fn format(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorKind> {
        self.request.format(writer)
    }

    pub(crate) fn on_task_error(self, err: TaskErrorKind) {
        self.promise.complete(Err(err.into()))
    }

    pub(crate) fn on_complete(self) {
        self.promise.complete(Ok(()))
    }
}
