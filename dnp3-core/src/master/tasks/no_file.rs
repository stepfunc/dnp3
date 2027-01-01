// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Stands in for the file tasks in a build without file transfer: one never exists

use core::marker::PhantomData;

use crate::app::FunctionCode;
use crate::app::format::write::HeaderWriter;
use crate::app::response::parse::Response;
use crate::master::MasterApplication;
use crate::master::TaskType;
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::tasks::Responded;

pub(crate) struct FileTask<A, S> {
    never: !,
    of: PhantomData<(A, S)>,
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<A: MasterApplication, S: Completions> FileTask<A, S> {
    pub(crate) fn write(&self, _writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        self.never
    }

    pub(crate) fn identity(&self) -> (TaskType, FunctionCode) {
        self.never
    }

    pub(crate) fn on_task_error(self, _err: TaskErrorDetail) {
        self.never
    }

    pub(crate) async fn respond(self, _response: &Response<'_>) -> Responded<A, S> {
        self.never
    }
}
