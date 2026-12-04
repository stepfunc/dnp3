// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A task the scheduler started, and every way it ends

use super::read::ReadOutcome;
use crate::app::{FunctionCode, Sequence};
use crate::master::association::{Association, AssociationMap};
use crate::master::error::{TaskError, TaskErrorKind};
use crate::master::promise::Promise;
use crate::master::tasks::command_no_ack::CommandNoAckTask;
use crate::master::tasks::{NonReadDone, NonReadStep, NonReadTask, ReadTask, SolicitedTask};
use crate::master::{MasterApplication, TaskType};
use crate::transport::FragmentAddr;
use crate::util::clock::{MonotonicClock, Now};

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
    pub(super) fn start<A: MasterApplication, C: MonotonicClock>(
        dest: FragmentAddr,
        task_type: TaskType,
        function: FunctionCode,
        associations: &mut AssociationMap<A, C>,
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
    fn notify_end<A: MasterApplication>(
        self,
        association: &mut Association<A>,
        result: Result<Sequence, TaskErrorKind>,
    ) {
        match result {
            Ok(seq) => association.notify_task_success(self.task_type, self.function, seq),
            Err(err) => association.notify_task_fail(self.task_type, err),
        }
    }
}

impl<A: MasterApplication> Started<SolicitedTask<A>> {
    pub(super) fn fail<C: MonotonicClock>(
        self,
        associations: &mut AssociationMap<A, C>,
        err: TaskErrorKind,
    ) {
        let Self { task, meta } = self;
        match task {
            SolicitedTask::Read(task) => Started { task, meta }.fail(associations, err),
            SolicitedTask::NonRead(task) => Started { task, meta }.fail(associations, err),
        }
    }
}

impl<A: MasterApplication> Started<ReadTask<A>> {
    /// Complete a read whose last fragment arrived, with the sequence of that fragment
    pub(super) fn complete<C: MonotonicClock>(
        self,
        associations: &mut AssociationMap<A, C>,
        outcome: &ReadOutcome,
        seq: Sequence,
    ) {
        if let Err(err) = outcome.result(&self.task) {
            return self.fail(associations, err);
        }
        let now = Now::read(associations.clock());
        match associations.get_mut(self.meta.dest.link) {
            Ok(assoc) => {
                assoc.complete_read(now, self.task, outcome.events_without_request_errors());
                self.meta.notify_end(assoc, Ok(seq));
            }
            Err(err) => self.task.on_task_error(err.into()),
        }
    }

    pub(super) fn fail<C: MonotonicClock>(
        self,
        associations: &mut AssociationMap<A, C>,
        err: TaskErrorKind,
    ) {
        let now = Now::read(associations.clock());
        match associations.get_mut(self.meta.dest.link) {
            Ok(assoc) => {
                assoc.fail_read(now, self.task, err);
                self.meta.notify_end(assoc, Err(err));
            }
            Err(_) => self.task.on_task_error(err),
        }
    }
}

impl<A: MasterApplication> Started<NonReadTask<A>> {
    pub(super) fn fail<C: MonotonicClock>(
        self,
        associations: &mut AssociationMap<A, C>,
        err: TaskErrorKind,
    ) {
        let now = Now::read(associations.clock());
        match associations.get_mut(self.meta.dest.link) {
            Ok(assoc) => {
                assoc.fail_non_read(now, self.task, err);
                self.meta.notify_end(assoc, Err(err));
            }
            Err(_) => self.task.on_task_error(err),
        }
    }
}

impl<A: MasterApplication> Started<NonReadDone<A>> {
    /// Complete a non-read task that is done, whose last request had this sequence
    pub(super) fn complete<C: MonotonicClock>(
        self,
        associations: &mut AssociationMap<A, C>,
        seq: Sequence,
    ) {
        let now = Now::read(associations.clock());
        match associations.get_mut(self.meta.dest.link) {
            Ok(assoc) => {
                let result = assoc.complete_non_read(now, self.task);
                self.meta.notify_end(assoc, result.map(|()| seq));
            }
            Err(err) => self.task.into_task().on_task_error(err.into()),
        }
    }
}

impl<A: MasterApplication> Started<NonReadStep<A>> {
    /// Fail a task that has another request to send, or that is done, replacing its outcome
    pub(super) fn fail<C: MonotonicClock>(
        self,
        associations: &mut AssociationMap<A, C>,
        err: TaskErrorKind,
    ) {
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

impl Started<CommandNoAckTask> {
    /// Complete a command once it's written, with the sequence of its request
    pub(super) fn complete<A: MasterApplication, C: MonotonicClock>(
        self,
        associations: &mut AssociationMap<A, C>,
        seq: Sequence,
    ) {
        self.task.complete();
        if let Ok(assoc) = associations.get_mut(self.meta.dest.link) {
            self.meta.notify_end(assoc, Ok(seq));
        }
    }

    pub(super) fn fail<A: MasterApplication, C: MonotonicClock>(
        self,
        associations: &mut AssociationMap<A, C>,
        err: TaskErrorKind,
    ) {
        self.task.on_task_error(err);
        if let Ok(assoc) = associations.get_mut(self.meta.dest.link) {
            self.meta.notify_end(assoc, Err(err));
        }
    }
}

/// A link status request and whoever waits for its answer. It has no application sequence and no
/// task notifications
pub(super) struct LinkCheck {
    pub(super) promise: Promise<Result<(), TaskError>>,
    pub(super) dest: FragmentAddr,
}

impl LinkCheck {
    pub(super) fn complete(self) {
        self.promise.complete(Ok(()));
    }

    pub(super) fn fail(self, err: TaskErrorKind) {
        self.promise.complete(Err(err.into()));
    }
}
