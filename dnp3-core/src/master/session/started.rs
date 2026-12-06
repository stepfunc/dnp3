// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A task the scheduler started, and every way it ends

use super::read::ReadOutcome;
use crate::app::{FunctionCode, Sequence};
use crate::master::association::{Association, AssociationMap, RegisteredDest};
use crate::master::completion::{Complete, Completions};
use crate::master::error::{TaskError, TaskErrorDetail};
use crate::master::tasks::command_no_ack::CommandNoAckTask;
use crate::master::tasks::{
    NonReadDone, NonReadStep, NonReadTask, ReadTask, RequestError, SolicitedTask,
};
use crate::master::{MasterApplication, TaskType};
use crate::transport::FragmentAddr;

/// A task the scheduler started
pub(super) struct Started<T> {
    pub(super) task: T,
    pub(super) meta: TaskMeta,
}

/// Where a started task is going, and what its notifications report: its type and the function it
/// started with, which a later request (OPERATE after SELECT) doesn't change
#[derive(Copy, Clone)]
pub(super) struct TaskMeta {
    id: RegisteredDest,
    task_type: TaskType,
    function: FunctionCode,
}

impl TaskMeta {
    /// Start a task, telling the association's information callback, before its first request
    /// takes a sequence
    pub(super) fn start<A: MasterApplication, S: Completions>(
        id: RegisteredDest,
        task_type: TaskType,
        function: FunctionCode,
        associations: &mut AssociationMap<A, S>,
    ) -> Self {
        if let Ok(assoc) = associations.get_registered(id) {
            assoc.notify_task_start(task_type, function, assoc.seq());
        }
        Self {
            id,
            task_type,
            function,
        }
    }

    pub(super) fn dest(&self) -> FragmentAddr {
        self.id.dest()
    }

    /// The association, as it was registered when the task started
    pub(super) fn id(&self) -> RegisteredDest {
        self.id
    }

    /// Tell the association's information callback how the task ended. On success, with the
    /// function it started with and the sequence of its last request, or for a read, of its last
    /// fragment
    fn notify_end<A: MasterApplication, S: Completions>(
        self,
        association: &mut Association<A, S>,
        result: Result<Sequence, TaskErrorDetail>,
    ) {
        match result {
            Ok(seq) => association.notify_task_success(self.task_type, self.function, seq),
            Err(err) => association.notify_task_fail(self.task_type, err),
        }
    }
}

impl<A: MasterApplication, S: Completions> Started<SolicitedTask<A, S>> {
    pub(super) fn fail(self, associations: &mut AssociationMap<A, S>, err: TaskErrorDetail) {
        let Self { task, meta } = self;
        match task {
            SolicitedTask::Read(task) => Started { task, meta }.fail(associations, err),
            SolicitedTask::NonRead(task) => Started { task, meta }.fail(associations, err),
        }
    }
}

/// When a periodic poll whose read ended runs next
#[derive(Copy, Clone)]
pub(super) enum NextRun {
    /// one period after the time the master has: no callback ran since it was entered
    FromEntry,
    /// one period after the master's next entry: the read's callbacks ran since it was entered,
    /// so the time it has is from before them
    FromNextEntry,
    /// never: its request can't be formatted
    Never,
}

impl<A: MasterApplication, S: Completions> Started<ReadTask<A, S>> {
    /// Complete a read whose last fragment arrived, with the sequence of that fragment
    pub(super) fn complete(
        self,
        associations: &mut AssociationMap<A, S>,
        outcome: &ReadOutcome,
        seq: Sequence,
        next_run: NextRun,
    ) {
        let result = outcome.result(&self.task).map(|()| seq);
        let events = outcome.events_without_request_errors();
        self.end(associations, result, events, next_run);
    }

    /// Fail a read when no callback ran since the master was entered
    pub(super) fn fail(self, associations: &mut AssociationMap<A, S>, err: TaskErrorDetail) {
        self.end(associations, Err(err), false, NextRun::FromEntry);
    }

    /// Fail a read whose request can't be formatted. A periodic poll's never will be, so it's
    /// disabled
    pub(super) fn fail_format(self, associations: &mut AssociationMap<A, S>, err: TaskErrorDetail) {
        self.end(associations, Err(err), false, NextRun::Never);
    }

    /// End the read with `result`, the sequence of its last fragment or the error that failed it,
    /// and schedule a periodic poll's next run
    fn end(
        self,
        associations: &mut AssociationMap<A, S>,
        result: Result<Sequence, TaskErrorDetail>,
        events_without_request_errors: bool,
        next_run: NextRun,
    ) {
        let Self { task, meta } = self;
        let now = associations.now();
        let assoc = match associations.get_registered(meta.id) {
            Ok(assoc) => assoc,
            Err(no) => return task.on_task_error(result.err().unwrap_or_else(|| no.into())),
        };
        let run = match result {
            Ok(_) => assoc.complete_read(task, events_without_request_errors),
            Err(err) => assoc.fail_read(now, task, err),
        };
        let later = match (run, next_run) {
            (Some(run), NextRun::FromEntry) => {
                assoc.complete_poll(now, run);
                None
            }
            (Some(run), NextRun::Never) => {
                assoc.disable_poll(run);
                None
            }
            (Some(run), NextRun::FromNextEntry) => Some(run),
            (None, _) => None,
        };
        meta.notify_end(assoc, result);
        if let Some(run) = later {
            associations.complete_poll_later(meta.id, run);
        }
    }
}

impl<A: MasterApplication, S: Completions> Started<NonReadTask<A, S>> {
    pub(super) fn fail(self, associations: &mut AssociationMap<A, S>, err: TaskErrorDetail) {
        let now = associations.now();
        match associations.get_registered(self.meta.id) {
            Ok(assoc) => {
                assoc.fail_non_read(now, self.task, err);
                self.meta.notify_end(assoc, Err(err));
            }
            Err(_) => self.task.on_task_error(err),
        }
    }
}

impl<A: MasterApplication, S: Completions> Started<NonReadDone<A, S>> {
    /// Complete a non-read task that is done, whose last request had this sequence
    pub(super) fn complete(self, associations: &mut AssociationMap<A, S>, seq: Sequence) {
        let now = associations.now();
        let assoc = match associations.get_registered(self.meta.id) {
            Ok(assoc) => assoc,
            Err(err) => return self.task.into_task().on_task_error(err.into()),
        };
        match self.task {
            // the response that failed it may have waited on the application's clock, so the
            // retry counts from the next entry, like that of a time sync that fails to start
            NonReadDone::TimeSync(task, Err(err)) if task.is_auto() => {
                self.meta.notify_end(assoc, Err(err.task_error()));
                associations.fail_time_sync_later(self.meta.id, err);
            }
            done => {
                let result = assoc.complete_non_read(now, done);
                self.meta.notify_end(assoc, result.map(|()| seq));
            }
        }
    }
}

impl<A: MasterApplication, S: Completions> Started<NonReadStep<A, S>> {
    /// Fail a task that has another request to send, or that is done, replacing its outcome
    pub(super) fn fail(self, associations: &mut AssociationMap<A, S>, err: TaskErrorDetail) {
        let task = match self.task {
            NonReadStep::Next(task) => task,
            NonReadStep::Done(done) => done.into_task(),
        };
        Started {
            task,
            meta: self.meta,
        }
        .fail(associations, err);
    }
}

impl<D: Complete<Result<(), TaskError>>> Started<CommandNoAckTask<D>> {
    /// Complete a command once it's written, with the sequence of its request, unless its
    /// association was removed meanwhile
    pub(super) fn complete<A: MasterApplication, S: Completions>(
        self,
        associations: &mut AssociationMap<A, S>,
        seq: Sequence,
    ) {
        match associations.get_registered(self.meta.id) {
            Ok(assoc) => {
                self.task.complete();
                self.meta.notify_end(assoc, Ok(seq));
            }
            Err(err) => self.task.on_task_error(err.into()),
        }
    }

    pub(super) fn fail<A: MasterApplication, S: Completions>(
        self,
        associations: &mut AssociationMap<A, S>,
        err: TaskErrorDetail,
    ) {
        self.task.on_task_error(err);
        if let Ok(assoc) = associations.get_registered(self.meta.id) {
            self.meta.notify_end(assoc, Err(err));
        }
    }
}

/// A link status request and the user who waits for its answer, if any: a keep-alive has none.
/// It has no application sequence and no task notifications
pub(super) struct LinkCheck<D> {
    pub(super) done: Option<D>,
    pub(super) id: RegisteredDest,
}

impl<D: Complete<Result<(), TaskError>>> LinkCheck<D> {
    /// Where the request goes
    pub(super) fn dest(&self) -> FragmentAddr {
        self.id.dest()
    }

    /// Complete the check with the answer, unless its association was removed meanwhile
    pub(super) fn complete<A: MasterApplication, S: Completions>(
        self,
        associations: &AssociationMap<A, S>,
    ) {
        let result = associations
            .check_registered(self.id)
            .map_err(|err| TaskErrorDetail::from(err).into());
        self.finish(result);
    }

    pub(super) fn fail(self, err: TaskErrorDetail) {
        self.finish(Err(err.into()));
    }

    /// Fail the check with `err`, which a fragment from its outstation caused, or as removed if
    /// its association was removed meanwhile, since the fragment answers no request of its own
    pub(super) fn fail_unless_removed<A: MasterApplication, S: Completions>(
        self,
        associations: &AssociationMap<A, S>,
        err: TaskErrorDetail,
    ) {
        let err = match associations.check_registered(self.id) {
            Ok(()) => err,
            Err(removed) => removed.into(),
        };
        self.fail(err);
    }

    fn finish(self, result: Result<(), TaskError>) {
        if let Some(done) = self.done {
            done.complete(result);
        }
    }
}
