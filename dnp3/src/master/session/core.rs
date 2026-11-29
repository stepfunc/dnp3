// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::phase::{Phase, PollOutcome};
use crate::app::BufferSize;
use crate::master::association::{AssociationMap, MasterClock, Next};
use crate::master::tasks::AssociationTask;
use crate::transport::{Outbound, TransportResponse};
use crate::util::buffer::Buffer;
use crate::util::clock::MonotonicTime;
use crate::util::lifecycle::RunError;

/// Sans-I/O DNP3 master application layer: the associations, their scheduler, and the transmit
/// buffer. Each task, or idle wait, runs as a [`Running`] that owns its solicited response phase.
pub(super) struct MasterCore<C: MasterClock> {
    tx: Buffer,
    associations: AssociationMap<C>,
}

impl<C: MasterClock> MasterCore<C> {
    pub(super) fn new(
        tx_buffer_size: BufferSize<249, 2048>,
        associations: AssociationMap<C>,
    ) -> Self {
        Self {
            tx: tx_buffer_size.create_buffer(),
            associations,
        }
    }

    pub(super) fn associations(&mut self) -> &mut AssociationMap<C> {
        &mut self.associations
    }

    /// Take one step of the scheduler: the next task to run, or how long to idle
    pub(super) fn schedule(&mut self) -> Work {
        match self.associations.next_task() {
            Next::Now(task) => Work::Task(task),
            Next::NotBefore(time) => Work::Idle(Some(time)),
            Next::None => Work::Idle(None),
        }
    }

    /// Start a task [`Self::schedule`] returned, staging its first request
    pub(super) fn start(&mut self, task: AssociationTask) -> Running<'_, C> {
        let phase = Phase::start(task, &mut self.associations);
        self.run(phase)
    }

    /// Run with no task, to process what arrives while idle
    pub(super) fn idle(&mut self) -> Running<'_, C> {
        self.run(Phase::idle())
    }

    /// Reset every association, between communication sessions
    pub(super) fn reset(&mut self, err: RunError) {
        self.associations.reset(err);
    }

    fn run(&mut self, phase: Phase) -> Running<'_, C> {
        Running {
            phase,
            tx: &mut self.tx,
            associations: &mut self.associations,
        }
    }
}

/// What the scheduler chose
pub(super) enum Work {
    /// Run this task until it ends
    Task(AssociationTask),
    /// No task is ready: wait once, until this time if there is one
    Idle(Option<MonotonicTime>),
}

impl Work {
    /// The tracing span everything done for the work runs in: the task's, or none when idle. The
    /// scheduler has already prepared the task, which for a time sync reads the system time
    pub(super) fn span(&self) -> tracing::Span {
        match self {
            Self::Task(task) => {
                let id = task.details.get_id();
                tracing::info_span!("task", "type" = ?id, "dest" = task.dest.link.raw_value())
            }
            Self::Idle(_) => tracing::Span::none(),
        }
    }
}

/// A task, or an idle wait, from its start until the scheduler runs again. It owns the task, so
/// dropping it drops the task without reporting it.
pub(super) struct Running<'a, C: MasterClock> {
    phase: Phase,
    tx: &'a mut Buffer,
    associations: &'a mut AssociationMap<C>,
}

impl<C: MasterClock> Running<'_, C> {
    pub(super) fn associations(&mut self) -> &mut AssociationMap<C> {
        self.associations
    }

    /// Drive the task's timer, returning a [`Transmit`] borrow token to write, the deadline to
    /// wait on, or that it's time to schedule again.
    pub(super) fn poll(&mut self) -> Output<'_, C> {
        match self.phase.poll(self.tx, self.associations) {
            PollOutcome::Schedule => Output::Schedule,
            PollOutcome::Wait(deadline) => Output::Wait(deadline),
            PollOutcome::Transmit(outbound) => Output::Transmit(Transmit {
                outbound,
                phase: &mut self.phase,
                associations: self.associations,
            }),
        }
    }

    /// Process one fragment or link-layer message, staging any confirm or request to be returned
    /// by the next [`Self::poll`].
    ///
    /// Don't call it while a transmission is staged: input is then credited as link activity and
    /// otherwise ignored.
    pub(super) async fn handle_input(&mut self, input: TransportResponse<'_>) {
        self.phase.input(self.associations, input).await;
    }

    /// Fail the task with `err`, when the session ends with it
    pub(super) fn fail(self, err: RunError) {
        self.phase.fail(self.associations, err);
    }
}

/// Output of [`Running::poll`].
#[must_use]
pub(super) enum Output<'a, C: MasterClock> {
    /// Transmit this payload, then call [`Transmit::sent`] once the write completes.
    Transmit(Transmit<'a, C>),
    /// Wait for input or a handle message, until this deadline for the response.
    Wait(MonotonicTime),
    /// The task ended and was reported, or there was none: run the scheduler.
    Schedule,
}

/// Borrow token representing an outbound transmission in progress.
///
/// Holding `Transmit<'_, C>` borrows the [`Running`], statically preventing `handle_input` or
/// another `poll` while a write is underway. Call [`Self::sent`] once the write completes, or fail
/// the task with [`Running::fail`] if the write fails. Dropping `Transmit` without calling
/// [`Self::sent`] leaves the transmission staged, so the next `poll` offers it again.
#[must_use]
pub(super) struct Transmit<'a, C: MasterClock> {
    outbound: Outbound<'a>,
    phase: &'a mut Phase,
    associations: &'a mut AssociationMap<C>,
}

impl<'a, C: MasterClock> Transmit<'a, C> {
    /// The payload to write to the transport.
    pub(super) fn outbound(&self) -> Outbound<'a> {
        self.outbound
    }

    /// Commit the state transition after the write completes.
    pub(super) fn sent(self) {
        self.phase.sent(self.associations);
    }
}
