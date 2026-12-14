// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::master::completion::{Complete, Completions};
use crate::master::error::TaskErrorDetail;
use crate::master::request::ReadRequest;
use crate::master::tasks::{ReadTask, Task, TaskSink};
use crate::master::MasterApplication;
use alloc::boxed::Box;

/// A read the user requested, and where its measurements and its result go
pub(crate) enum SingleReadTask<R, S: Completions> {
    /// measurements to the association's application
    Application(ReadRequest, TaskSink<S>),
    /// measurements to the read's own reader, which goes back with the result if the read succeeds
    Reader(ReadRequest, Box<R>, S::ReadSink<R>),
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

    pub(crate) fn on_task_error(self, err: TaskErrorDetail) {
        match self {
            Self::Application(_, done) => done.complete(Err(err.into())),
            Self::Reader(_, reader, done) => {
                // dropped first, so a reader that reports from its drop has done so by the time
                // the requester learns of the failure
                drop(reader);
                done.complete(Err(err.into()))
            }
        }
    }

    pub(crate) fn on_complete(self) {
        match self {
            Self::Application(_, done) => done.complete(Ok(())),
            Self::Reader(_, reader, done) => done.complete(Ok(reader)),
        }
    }
}
