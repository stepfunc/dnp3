// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::phase::{Phase, PollOutcome};
use super::started::TaskInfo;
use crate::app::BufferSize;
use crate::master::association::{AssociationMap, MasterClock};
use crate::transport::{Outbound, TransportResponse};
use crate::util::buffer::Buffer;
use crate::util::clock::MonotonicTime;
use crate::util::lifecycle::RunError;

/// Sans-I/O DNP3 master application-layer protocol state machine.
pub(super) struct MasterCore<C: MasterClock> {
    phase: Phase,
    tx: Buffer,
    associations: AssociationMap<C>,
}

impl<C: MasterClock> MasterCore<C> {
    pub(super) fn new(
        tx_buffer_size: BufferSize<249, 2048>,
        associations: AssociationMap<C>,
    ) -> Self {
        Self {
            phase: Phase::idle(),
            tx: tx_buffer_size.create_buffer(),
            associations,
        }
    }

    pub(super) fn associations(&mut self) -> &mut AssociationMap<C> {
        &mut self.associations
    }

    /// The task the core is running, for its tracing span
    pub(super) fn task_info(&self) -> Option<TaskInfo> {
        self.phase.task_info()
    }

    /// Fail the active task with `err`, then reset every association, between communication sessions
    pub(super) fn reset(&mut self, err: RunError) {
        TaskInfo::span(self.phase.task_info())
            .in_scope(|| self.phase.reset(&mut self.associations, err));
        self.associations.reset(err);
    }

    /// Drop the active task without reporting it, as dropping the run future does
    pub(super) fn abandon(&mut self) {
        self.phase.abandon();
    }

    /// Drive timers and the scheduler, returning either a [`Transmit`] borrow token to write or
    /// the next deadline to wait on.
    pub(super) fn poll(&mut self) -> Output<'_, C> {
        match self.phase.poll(&mut self.tx, &mut self.associations) {
            PollOutcome::Wait(deadline) => Output::Wait(deadline),
            PollOutcome::Transmit(outbound) => Output::Transmit(Transmit {
                outbound,
                phase: &mut self.phase,
                associations: &mut self.associations,
            }),
        }
    }

    /// Process one fragment or link-layer message, staging any confirm or request to be returned
    /// by the next [`Self::poll`].
    ///
    /// Call it only after `poll` returned [`Output::Wait`]: while a transmission is staged, input is
    /// credited as link activity and otherwise ignored.
    pub(super) async fn handle_input(&mut self, input: TransportResponse<'_>) {
        self.phase.input(&mut self.associations, input).await;
    }
}

/// Output of [`MasterCore::poll`].
#[must_use]
pub(super) enum Output<'a, C: MasterClock> {
    /// Transmit this payload, then call [`Transmit::sent`] once the write completes.
    Transmit(Transmit<'a, C>),
    /// Nothing to transmit now; wait for input, a handle message, or the deadline.
    Wait(Option<MonotonicTime>),
}

/// Borrow token representing an outbound transmission in progress.
///
/// Holding `Transmit<'_, C>` borrows `&mut MasterCore<C>`, statically preventing `handle_input`
/// or another `poll` while a write is underway. Call [`Self::sent`] once the write completes, or
/// fail the task with [`MasterCore::reset`] if the write fails. Dropping `Transmit` without
/// calling [`Self::sent`] leaves the transmission staged, so the next `poll` offers it again.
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

    /// The task this transmission is for, for its tracing span
    pub(super) fn task_info(&self) -> Option<TaskInfo> {
        self.phase.task_info()
    }

    /// Commit the state transition after the write completes.
    pub(super) fn sent(self) {
        self.phase.sent(self.associations);
    }
}
