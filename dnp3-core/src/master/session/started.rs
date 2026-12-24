// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A task the scheduler started, and every way it ends

use super::read::ReadOutcome;
use crate::app::{FunctionCode, Sequence};
use crate::master::association::{Association, AssociationMap};
use crate::master::completion::{Complete, Completions};
use crate::master::error::{TaskError, TaskErrorDetail};
use crate::master::tasks::command_no_ack::CommandNoAckTask;
use crate::master::tasks::{NonReadDone, NonReadTask, ReadTask, SolicitedTask};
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
    dest: FragmentAddr,
    task_type: TaskType,
    function: FunctionCode,
}

impl TaskMeta {
    /// Start a task, telling the association's information callback, before its first request
    /// takes a sequence
    pub(super) fn start<A: MasterApplication, S: Completions>(
        dest: FragmentAddr,
        task_type: TaskType,
        function: FunctionCode,
        associations: &mut AssociationMap<A, S>,
    ) -> Self {
        if let Ok(assoc) = associations.get_mut(dest.link) {
            assoc.notify_task_start(task_type, function, assoc.seq());
        }
        Self {
            dest,
            task_type,
            function,
        }
    }

    pub(super) fn dest(&self) -> FragmentAddr {
        self.dest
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

impl<A: MasterApplication, S: Completions> Started<ReadTask<A, S>> {
    /// Complete a read whose last fragment arrived, or whose handler aborted it on a fragment,
    /// with the sequence of that fragment. Without its association, which was removed, only its
    /// requester is told
    pub(super) fn complete(
        self,
        associations: &mut AssociationMap<A, S>,
        outcome: &ReadOutcome,
        seq: Sequence,
    ) {
        if let Err(err) = outcome.result(&self.task) {
            return self.fail(associations, err);
        }
        let Ok(assoc) = associations.get_mut(self.meta.dest.link) else {
            return self.task.succeed();
        };
        assoc.complete_read(self.task, outcome.events_without_request_errors());
        self.meta.notify_end(assoc, Ok(seq));
    }

    pub(super) fn fail(self, associations: &mut AssociationMap<A, S>, err: TaskErrorDetail) {
        match associations.get_mut(self.meta.dest.link) {
            Ok(assoc) => {
                assoc.fail_read(self.task, err);
                self.meta.notify_end(assoc, Err(err));
            }
            Err(_) => drop(self.task.on_task_error(err)),
        }
    }

    /// Fail a read whose request can't be formatted. A periodic poll's never will be, so it's
    /// disabled
    pub(super) fn fail_format(self, associations: &mut AssociationMap<A, S>, err: TaskErrorDetail) {
        if let ReadTask::PeriodicPoll(poll) = &self.task {
            if let Ok(assoc) = associations.get_mut(self.meta.dest.link) {
                assoc.disable_poll(poll.run());
            }
        }
        self.fail(associations, err);
    }
}

impl<A: MasterApplication, S: Completions> Started<NonReadTask<A, S>> {
    pub(super) fn fail(self, associations: &mut AssociationMap<A, S>, err: TaskErrorDetail) {
        match associations.get_mut(self.meta.dest.link) {
            Ok(assoc) => {
                assoc.fail_non_read(self.task, err);
                self.meta.notify_end(assoc, Err(err));
            }
            Err(_) => self.task.on_task_error(err),
        }
    }
}

impl<A: MasterApplication, S: Completions> Started<NonReadDone<A, S>> {
    /// Complete a non-read task that is done, whose last request had this sequence. Without its
    /// association, which was removed, only its requester is told
    pub(super) fn complete(self, associations: &mut AssociationMap<A, S>, seq: Sequence) {
        let Ok(assoc) = associations.get_mut(self.meta.dest.link) else {
            let _: Result<(), TaskErrorDetail> = self.task.report();
            return;
        };
        let result = assoc.complete_non_read(self.task);
        self.meta.notify_end(assoc, result.map(|()| seq));
    }
}

impl<D: Complete<Result<(), TaskError>>> Started<CommandNoAckTask<D>> {
    /// Complete a command once it's written, with the sequence of its request
    pub(super) fn complete<A: MasterApplication, S: Completions>(
        self,
        associations: &mut AssociationMap<A, S>,
        seq: Sequence,
    ) {
        self.task.complete();
        if let Ok(assoc) = associations.get_mut(self.meta.dest.link) {
            self.meta.notify_end(assoc, Ok(seq));
        }
    }

    pub(super) fn fail<A: MasterApplication, S: Completions>(
        self,
        associations: &mut AssociationMap<A, S>,
        err: TaskErrorDetail,
    ) {
        self.task.on_task_error(err);
        if let Ok(assoc) = associations.get_mut(self.meta.dest.link) {
            self.meta.notify_end(assoc, Err(err));
        }
    }
}

/// A link status request and the user who waits for its answer, if any: a keep-alive has none.
/// It has no application sequence and no task notifications
pub(super) struct LinkCheck<D> {
    pub(super) done: Option<D>,
    pub(super) dest: FragmentAddr,
}

impl<D: Complete<Result<(), TaskError>>> LinkCheck<D> {
    /// Complete the check with the answer
    pub(super) fn complete(self) {
        self.finish(Ok(()));
    }

    pub(super) fn fail(self, err: TaskErrorDetail) {
        self.finish(Err(err.into()));
    }

    fn finish(self, result: Result<(), TaskError>) {
        if let Some(done) = self.done {
            done.complete(result);
        }
    }
}
