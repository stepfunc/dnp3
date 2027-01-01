// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::FunctionCode;
use crate::app::format::write::HeaderWriter;
use crate::app::response::parse::Response;
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::file::{FileError, FileErrorDetail};
use crate::master::tasks::file::authenticate::AuthFileRequest;
use crate::master::tasks::file::close::CloseFileRequest;
use crate::master::tasks::file::directory::DirectoryResult;
use crate::master::tasks::file::get_info::GetFileInfoRequest;
use crate::master::tasks::file::read::FileReadTask;
use crate::master::tasks::file::write_block::WriteBlockRequest;
use crate::master::tasks::{
    OneShotTask, RequestError, Responded, ResponseTask, Step, fail, proceed,
};
use crate::master::{MasterApplication, OpenFileRequest, TaskType};

/// A task that makes a file request
pub(crate) enum FileTask<A: MasterApplication, S: Completions> {
    /// Read file from the outstation, or a directory's listing
    Read(FileReadTask<A::FileReader, S::Sink<DirectoryResult>>),
    /// Send username/password and get back an auth key
    Auth(OneShotTask<AuthFileRequest, S>),
    /// Open a file on the outstation
    Open(OneShotTask<OpenFileRequest, S>),
    /// Close a file on the outstation
    Close(OneShotTask<CloseFileRequest, S>),
    /// Write a file block
    WriteBlock(OneShotTask<WriteBlockRequest, S>),
    /// get info about a file
    GetInfo(OneShotTask<GetFileInfoRequest, S>),
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<A: MasterApplication, S: Completions> FileTask<A, S> {
    pub(crate) fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        match self {
            Self::Read(task) => task.write(writer),
            Self::Auth(task) => task.write(writer),
            Self::Open(task) => task.write(writer),
            Self::Close(task) => task.write(writer),
            Self::WriteBlock(task) => task.write(writer),
            Self::GetInfo(task) => task.write(writer),
        }
    }

    /// The task's type and the function of its current request
    pub(crate) fn identity(&self) -> (TaskType, FunctionCode) {
        match self {
            Self::Read(task) => (task.task_type(), task.function()),
            Self::Auth(task) => (task.task_type(), task.function()),
            Self::Open(task) => (task.task_type(), task.function()),
            Self::Close(task) => (task.task_type(), task.function()),
            Self::WriteBlock(task) => (task.task_type(), task.function()),
            Self::GetInfo(task) => (task.task_type(), task.function()),
        }
    }

    /// Fail the task, reporting to its requester
    pub(crate) fn on_task_error(self, err: TaskErrorDetail) {
        match self {
            Self::Read(task) => fail(task, err),
            Self::Auth(task) => fail(task, err),
            Self::Open(task) => fail(task, err),
            Self::Close(task) => fail(task, err),
            Self::WriteBlock(task) => fail(task, err),
            Self::GetInfo(task) => fail(task, err),
        }
    }

    /// Go on with the task after the response to its request
    //
    // An `async fn`, or moving the task out of `self` before the await, would make the future of the
    // master's `Input::handle` hold the task twice. The response is borrowed for the same reason.
    //
    // With plain callbacks it would be inlined, and much of what's around it too: on a Cortex-M0
    // that took 7 KB more flash and 230 bytes more stack
    #[inline(never)]
    pub(crate) fn respond(
        mut self,
        response: &Response<'_>,
    ) -> impl Future<Output = Responded<A, S>> {
        async move {
            // only a read awaits anything: its reader
            let step = match &mut self {
                Self::Read(task) => task.on_response(response).await,
                _ => Ok(Step::Next),
            };
            match self {
                Self::Read(task) => proceed(task, step, |task| Self::Read(task).into()),
                Self::Auth(task) => task.respond(*response),
                Self::Open(task) => task.respond(*response),
                Self::Close(task) => task.respond(*response),
                Self::WriteBlock(task) => task.respond(*response),
                Self::GetInfo(task) => task.respond(*response),
            }
        }
    }
}

impl RequestError for FileErrorDetail {
    type Public = FileError;

    fn task_error(self) -> TaskErrorDetail {
        match self {
            FileErrorDetail::Task(err) => err,
            FileErrorDetail::WrongHandle
            | FileErrorDetail::BadBlockNum
            | FileErrorDetail::BadBlockSize => TaskErrorDetail::UnexpectedResponseHeaders,
            FileErrorDetail::BadStatus(_)
            | FileErrorDetail::NoPermission
            | FileErrorDetail::AbortByUser
            | FileErrorDetail::MaxLengthExceeded => TaskErrorDetail::OperationFailed,
        }
    }
}

#[cfg(all(test, dnp3_no_panic, not(any(feature = "tracing", feature = "log"))))]
mod no_panic_steps {
    use super::*;

    impl<A: MasterApplication, S: Completions> FileTask<A, S> {
        /// What [`Self::respond`] does, but for what allocates and the calls to a file's reader
        pub(crate) fn run_steps(self, response: Response<'_>) -> Responded<A, S> {
            match self {
                Self::Read(mut task) => {
                    let step = task.run_steps(response);
                    proceed(task, step, |task| Self::Read(task).into())
                }
                Self::Auth(task) => task.respond(response),
                Self::Open(task) => task.respond(response),
                Self::Close(task) => task.respond(response),
                Self::WriteBlock(task) => task.respond(response),
                // the information about a file allocates its name
                Self::GetInfo(task) => {
                    fail(task, TaskErrorDetail::UnexpectedResponseHeaders);
                    Err(TaskErrorDetail::UnexpectedResponseHeaders)
                }
            }
        }
    }
}
