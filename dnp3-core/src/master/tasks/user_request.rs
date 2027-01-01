// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::mem::DropGuard;
use core::time::Duration;

use crate::master::completion::Completions;
use crate::master::error::{CommandError, TaskErrorDetail, TimeSyncError};
use crate::master::request::{CommandHeaders, CommandMode, ReadRequest, TimeSyncProcedure};
use crate::master::tasks::command::CommandTask;
use crate::master::tasks::command_no_ack::CommandNoAckTask;
use crate::master::tasks::empty_response::{EmptyResponseFunction, EmptyResponseRequest};
use crate::master::tasks::read::SingleReadTask;
use crate::master::tasks::restart::RestartType;
use crate::master::tasks::time::PendingTimeSync;
use crate::master::tasks::{OneShot, Task};
use crate::master::{DeadBandHeader, MasterApplication, Request, TaskError};

type PendingTask<A, S> = DropGuard<Task<A, S>, fn(Task<A, S>)>;

/// A request to an outstation, with the sink of the family `S` that's completed with its outcome.
/// A file read has a [`FileReader`](crate::master::FileReader) in place of the sink
///
/// Pass it to [`Session::request`](crate::master::Session::request) with the outstation's address,
/// or to [`Self::fail`] if it won't be made. One that is dropped instead, as with the queue it waits
/// in, fails with [`TaskErrorKind::Shutdown`](crate::master::TaskErrorKind::Shutdown), so the sink
/// is completed in the drop. If your queue can refuse a request without completing it, make the
/// request once it has a place.
#[must_use = "submit the request to a session or fail it"]
pub struct UserRequest<A: MasterApplication, S: Completions> {
    task: PendingTask<A, S>,
}

impl<A: MasterApplication, S: Completions> core::fmt::Debug for UserRequest<A, S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("UserRequest").finish_non_exhaustive()
    }
}

impl<A: MasterApplication, S: Completions> UserRequest<A, S> {
    /// Read `request`, delivering its measurements to the association's application
    pub fn read(request: ReadRequest, done: S::Sink<Result<(), TaskError>>) -> Self {
        Self::new(SingleReadTask::Application(request, done))
    }

    /// Read `request`, delivering its measurements to `reader` instead of the application, and
    /// completing `done` with the reader if the read succeeds. If the read fails, the reader is
    /// dropped
    ///
    /// The reader is kept in a box while the read runs. Pass a `Box` to have that same box back
    /// in the result, and so reuse it for the next read without allocating. A reader passed by
    /// value is boxed here
    pub fn read_with<B: Into<Box<A::RequestReader>>>(
        request: ReadRequest,
        reader: B,
        done: S::Sink<Result<Box<A::RequestReader>, TaskError>>,
    ) -> Self {
        Self::new(SingleReadTask::Reader(request, reader.into(), done))
    }

    /// Send `request` with `function`, expecting an empty response
    pub fn expect_empty_response(
        function: EmptyResponseFunction,
        request: Request,
        done: S::Sink<Result<(), TaskError>>,
    ) -> Self {
        Self::new(OneShot::new(
            EmptyResponseRequest::Generic(function, request),
            done,
        ))
    }

    /// Operate the controls of `headers`, as `mode` says
    pub fn operate(
        mode: CommandMode,
        headers: CommandHeaders,
        done: S::Sink<Result<(), CommandError>>,
    ) -> Self {
        Self::new(CommandTask::from_mode(mode, headers, done))
    }

    /// Operate with `DIRECT_OPERATE_NO_ACK`, which completes once it's written
    pub fn operate_no_ack(headers: CommandHeaders, done: S::Sink<Result<(), TaskError>>) -> Self {
        Self::new(CommandNoAckTask::new(headers, done))
    }

    /// Cold restart the outstation, completing with the delay it says it needs
    pub fn cold_restart(done: S::Sink<Result<Duration, TaskError>>) -> Self {
        Self::new(OneShot::new(RestartType::ColdRestart, done))
    }

    /// Warm restart the outstation, completing with the delay it says it needs
    pub fn warm_restart(done: S::Sink<Result<Duration, TaskError>>) -> Self {
        Self::new(OneShot::new(RestartType::WarmRestart, done))
    }

    /// Synchronize the time with `procedure`
    pub fn synchronize_time(
        procedure: TimeSyncProcedure,
        done: S::Sink<Result<(), TimeSyncError>>,
    ) -> Self {
        Self::new(PendingTimeSync::user(procedure, done))
    }

    /// Write the analog input dead-bands of `headers`
    pub fn write_dead_bands(
        headers: Vec<DeadBandHeader>,
        done: S::Sink<Result<(), TaskError>>,
    ) -> Self {
        Self::new(OneShot::new(EmptyResponseRequest::DeadBands(headers), done))
    }

    /// Send a link status request, which completes when the link answers
    pub fn check_link_status(done: S::Sink<Result<(), TaskError>>) -> Self {
        Self::new(Task::LinkStatus(Some(done)))
    }

    /// Complete the request, which wasn't made, with `err`, as a session completes one it refuses
    pub fn fail(self, err: TaskError) {
        self.into_task().on_task_error(err.0);
    }

    pub(super) fn new<T: Into<Task<A, S>>>(task: T) -> Self {
        Self {
            task: DropGuard::new(task.into(), |task| {
                task.on_task_error(TaskErrorDetail::Shutdown)
            }),
        }
    }

    pub(crate) fn into_task(self) -> Task<A, S> {
        DropGuard::dismiss(self.task)
    }
}
