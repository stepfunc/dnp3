// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A task the scheduler started, and every way it ends

use super::read::ReadOutcome;
use crate::app::{FunctionCode, Sequence};
use crate::master::association::{AssociationMap, MasterClock};
use crate::master::error::{TaskError, TaskErrorKind};
use crate::master::promise::Promise;
use crate::master::tasks::command_no_ack::CommandNoAckTask;
use crate::master::tasks::{NonReadDone, NonReadTask, ReadTask, SolicitedTask, TaskId};
use crate::master::TaskType;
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
    pub(super) dest: FragmentAddr,
    task_type: TaskType,
    function: FunctionCode,
}

/// What names a task in its tracing span
#[derive(Copy, Clone)]
pub(super) struct TaskInfo {
    pub(super) id: TaskId,
    pub(super) dest: FragmentAddr,
}

impl TaskInfo {
    pub(super) fn span(info: Option<Self>) -> tracing::Span {
        match info {
            Some(info) => {
                tracing::info_span!("task", "type" = ?info.id, "dest" = info.dest.link.raw_value())
            }
            None => tracing::Span::none(),
        }
    }
}

impl TaskMeta {
    pub(super) fn new(dest: FragmentAddr, task_type: TaskType, function: FunctionCode) -> Self {
        Self {
            dest,
            task_type,
            function,
        }
    }

    pub(super) fn info(self) -> TaskInfo {
        TaskInfo {
            id: TaskId::Function(self.function),
            dest: self.dest,
        }
    }

    /// Tell the association's information callback that the task started
    pub(super) fn notify_start<C: MasterClock>(self, associations: &mut AssociationMap<C>) {
        if let Ok(assoc) = associations.get_mut(self.dest.link) {
            assoc.notify_task_start(self.task_type, self.function, assoc.seq());
        }
    }

    /// Tell the association's information callback how the task ended: with the function it
    /// started with and the sequence of its last request
    fn notify_end<C: MasterClock>(
        self,
        associations: &mut AssociationMap<C>,
        result: Result<Sequence, TaskErrorKind>,
    ) {
        if let Ok(assoc) = associations.get_mut(self.dest.link) {
            match result {
                Ok(seq) => assoc.notify_task_success(self.task_type, self.function, seq),
                Err(err) => assoc.notify_task_fail(self.task_type, err),
            }
        }
    }
}

impl Started<SolicitedTask> {
    pub(super) fn fail<C: MasterClock>(
        self,
        associations: &mut AssociationMap<C>,
        err: TaskErrorKind,
    ) {
        let Self { task, meta } = self;
        match task {
            SolicitedTask::Read(task) => Started { task, meta }.fail(associations, err),
            SolicitedTask::NonRead(task) => Started { task, meta }.fail(associations, err),
        }
    }
}

impl Started<ReadTask> {
    /// Complete a read whose last fragment arrived, with the sequence of that fragment
    pub(super) fn complete<C: MasterClock>(
        self,
        associations: &mut AssociationMap<C>,
        outcome: &ReadOutcome,
        seq: Sequence,
    ) {
        if let Err(err) = outcome.result(&self.task) {
            return self.fail(associations, err);
        }
        match associations.get_mut(self.meta.dest.link) {
            Ok(assoc) => assoc.complete_read(self.task, outcome.events_without_request_errors()),
            Err(err) => self.task.on_task_error(err.into()),
        }
        self.meta.notify_end(associations, Ok(seq));
    }

    pub(super) fn fail<C: MasterClock>(
        self,
        associations: &mut AssociationMap<C>,
        err: TaskErrorKind,
    ) {
        match associations.get_mut(self.meta.dest.link) {
            Ok(assoc) => assoc.fail_read(self.task, err),
            Err(_) => self.task.on_task_error(err),
        }
        self.meta.notify_end(associations, Err(err));
    }
}

impl Started<NonReadTask> {
    pub(super) fn fail<C: MasterClock>(
        self,
        associations: &mut AssociationMap<C>,
        err: TaskErrorKind,
    ) {
        match associations.get_mut(self.meta.dest.link) {
            Ok(assoc) => assoc.fail_non_read(self.task, err),
            Err(_) => self.task.on_task_error(err),
        }
        self.meta.notify_end(associations, Err(err));
    }
}

impl Started<NonReadDone> {
    /// Complete a non-read task that is done, whose last request had this sequence
    pub(super) fn complete<C: MasterClock>(
        self,
        associations: &mut AssociationMap<C>,
        seq: Sequence,
    ) {
        let result = match associations.get_mut(self.meta.dest.link) {
            Ok(assoc) => assoc.complete_non_read(self.task),
            Err(err) => {
                let err = err.into();
                self.task.into_task().on_task_error(err);
                Err(err)
            }
        };
        self.meta.notify_end(associations, result.map(|()| seq));
    }

    /// Fail a task that is done, replacing its outcome with `err`
    pub(super) fn fail<C: MasterClock>(
        self,
        associations: &mut AssociationMap<C>,
        err: TaskErrorKind,
    ) {
        let task = self.task.into_task();
        Started {
            task,
            meta: self.meta,
        }
        .fail(associations, err);
    }
}

impl Started<CommandNoAckTask> {
    /// Complete a command once it's written, with the sequence of its request
    pub(super) fn complete<C: MasterClock>(
        self,
        associations: &mut AssociationMap<C>,
        seq: Sequence,
    ) {
        self.task.complete();
        self.meta.notify_end(associations, Ok(seq));
    }

    pub(super) fn fail<C: MasterClock>(
        self,
        associations: &mut AssociationMap<C>,
        err: TaskErrorKind,
    ) {
        self.task.on_task_error(err);
        self.meta.notify_end(associations, Err(err));
    }
}

/// A link status request and whoever waits for its answer. It has no application sequence and no
/// task notifications
pub(super) struct LinkCheck {
    pub(super) promise: Promise<Result<(), TaskError>>,
    pub(super) dest: FragmentAddr,
}

impl LinkCheck {
    pub(super) fn info(&self) -> TaskInfo {
        TaskInfo {
            id: TaskId::LinkStatus,
            dest: self.dest,
        }
    }

    pub(super) fn complete(self) {
        self.promise.complete(Ok(()));
    }

    pub(super) fn fail(self, err: TaskErrorKind) {
        self.promise.complete(Err(err.into()));
    }
}
