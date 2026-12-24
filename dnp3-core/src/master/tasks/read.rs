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

/// A read the user requested, and where its measurements and its result go
pub(crate) enum SingleReadTask<R, S: Completions> {
    /// measurements to the association's application
    Application(ReadRequest, TaskSink<S>),
    /// measurements to the read's own reader, which goes back with the result if the read succeeds
    Reader(ReadRequest, Box<R>, S::Sink<Result<Box<R>, TaskError>>),
}

impl<A: MasterApplication, S: Completions> From<SingleReadTask<A::RequestReader, S>>
    for Task<A, S>
{
    fn from(value: SingleReadTask<A::RequestReader, S>) -> Self {
        ReadTask::SingleRead(value).wrap()
    }
}

impl<R, S: Completions> SingleReadTask<R, S> {
    pub(crate) fn format(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        match self {
            Self::Application(request, _) | Self::Reader(request, _, _) => request.format(writer),
        }
    }

    /// Report how the read ended to its requester, with the reader if it succeeded
    pub(crate) fn end(self, result: Result<(), TaskErrorDetail>) {
        let result = result.map_err(TaskError::from);
        match self {
            Self::Application(_, done) => done.complete(result),
            // the reader of a failed read is dropped after the failure is reported
            Self::Reader(_, reader, done) => match result {
                Ok(()) => done.complete(Ok(reader)),
                Err(err) => done.complete(Err(err)),
            },
        }
    }
}
