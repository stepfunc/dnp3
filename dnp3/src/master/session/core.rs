// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;

use super::phase::{format, Phase, PollOutcome};
use crate::app::{BufferSize, Period, Sequence};
use crate::link::EndpointAddress;
use crate::master::association::{AssociationConfig, AssociationMap};
use crate::master::completion::Completions;
use crate::master::error::{AssociationErrorKind, PollErrorKind};
use crate::master::poll::PollId;
use crate::master::request::{PollRequest, ReadRequest};
use crate::master::MasterApplication;
use crate::transport::{FragmentAddr, Outbound, TransportResponse};
use crate::util::buffer::Buffer;
use crate::util::clock::{MonotonicTime, Now};
use crate::util::end::EndReason;

/// Sans-I/O DNP3 master application layer: the associations, their scheduler, the task in
/// progress and the transmit buffer.
///
/// It has no clock: the driver passes the time into each call. Nor does it know how requesters
/// wait for their results: each request carries a sink of the family `S`, which the core
/// completes once, when the request ends.
pub(crate) struct MasterCore<A: MasterApplication, S: Completions> {
    phase: Phase<A, S>,
    tx: Buffer,
    associations: AssociationMap<A, S>,
}

impl<A: MasterApplication, S: Completions> MasterCore<A, S> {
    pub(crate) fn new(tx_buffer_size: BufferSize<249, 2048>) -> Self {
        Self {
            phase: Phase::new(),
            tx: tx_buffer_size.create_buffer(),
            associations: AssociationMap::new(),
        }
    }

    pub(crate) fn associations(&mut self) -> &mut AssociationMap<A, S> {
        &mut self.associations
    }

    /// Start the timers of the associations and polls added so far, such as keep-alives and
    /// periodic polls, at `now`, the first time it's called. Those added later start when they're
    /// added.
    pub(crate) fn start(&mut self, now: Now) {
        self.associations.start(now);
    }

    /// Add an association at `now`, unless the master has one with its address
    pub(crate) fn add_association(
        &mut self,
        address: FragmentAddr,
        config: AssociationConfig,
        app: A,
        now: Now,
    ) -> Result<(), AssociationErrorKind> {
        self.associations.register(address, config, app, now)
    }

    /// Add a poll to the association with `address` at `now`, once its READ is shown to format
    /// into the transmit buffer: formatting it later can't fail
    ///
    /// The check consumes no sequence number and reports nothing to the application.
    pub(crate) fn add_poll(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        period: Period,
        now: Now,
    ) -> Result<PollId, PollErrorKind> {
        self.associations.get_mut(address)?;
        // a staged transmission is formatted again by the next poll, so the buffer is free here
        format(&mut self.tx, Sequence::default(), &request)
            .map_err(PollErrorKind::InvalidRequest)?;
        // frozen only once it's checked, so a request that's rejected isn't copied
        let request = PollRequest::from(request);
        Ok(self.associations.add_poll(address, request, period, now)?)
    }

    /// Run the poll with `id` at `now`, or as soon as the master starts if it hasn't
    pub(crate) fn demand_poll(&mut self, id: PollId, now: Now) -> Result<(), PollErrorKind> {
        self.associations.demand_poll(id, now)
    }

    pub(crate) fn remove_poll(&mut self, id: PollId) -> Result<(), PollErrorKind> {
        self.associations.remove_poll(id)
    }

    /// The tracing span of the task in progress, or none
    pub(super) fn span(&self) -> tracing::Span {
        self.phase.span().clone()
    }

    /// Drive the task in progress at `now`, or start the next one, returning a [`Transmit`]
    /// borrow token to write, the deadline to wait on, or [`Output::Repoll`] when a task ended
    /// without either.
    pub(super) fn poll(&mut self, now: Now) -> Output<'_, A, S> {
        self.associations.enter(now);
        match self.phase.poll(&mut self.tx, &mut self.associations) {
            PollOutcome::Repoll => Output::Repoll,
            PollOutcome::Wait(deadline) => Output::Wait(deadline),
            PollOutcome::Transmit(outbound) => Output::Transmit(Transmit {
                outbound,
                phase: &mut self.phase,
                associations: &mut self.associations,
            }),
        }
    }

    /// Process one fragment or link-layer message that arrived at `now`, staging any confirm or
    /// request to be returned by the next [`Self::poll`].
    ///
    /// A task that ended before it stays for a later poll to report with [`Output::Repoll`], once
    /// any confirm the input stages is sent.
    /// Don't call it while a transmission is staged: input is then credited as link activity and
    /// otherwise ignored. Dropping the future while it awaits a callback drops the task in
    /// progress without reporting it.
    ///
    /// The core takes `now` when this is called, not when the future is first polled. It's not an
    /// `async fn`, which would keep `now` in its future for as long as it runs.
    pub(super) fn handle_input<'a>(
        &'a mut self,
        input: TransportResponse<'a>,
        now: Now,
    ) -> impl Future<Output = ()> + 'a {
        self.associations.enter(now);
        self.phase.input(&mut self.associations, input)
    }

    /// Fail the task in progress, if any, when the session ends with it at `now`, for `reason`
    pub(super) fn fail(&mut self, reason: EndReason, now: Now) {
        self.associations.enter(now);
        self.phase.fail(&mut self.associations, reason.into());
    }

    /// Reset every association, between communication sessions that ended for `reason`
    pub(super) fn reset(&mut self, reason: EndReason) {
        self.associations.reset(reason.into());
    }

    /// Drop the task in progress without reporting it, when the driver is dropped
    pub(super) fn abandon(&mut self) {
        self.phase.abandon();
    }
}

/// Output of [`MasterCore::poll`].
#[must_use]
pub(super) enum Output<'a, A: MasterApplication, S: Completions> {
    /// Transmit this payload, then call [`Transmit::sent`] once the write completes.
    Transmit(Transmit<'a, A, S>),
    /// Wait for input or a handle message, until this deadline if there is one: a response's,
    /// or, when no task is due, the time the next one is.
    Wait(Option<MonotonicTime>),
    /// A task ended, or a time sync failed to start, without anything to transmit or wait for:
    /// poll again.
    ///
    /// A task boundary is reported by a later poll once any transmission the core already owes,
    /// such as a confirm of an unsolicited response that arrived after the task ended, is sent.
    Repoll,
}

/// Borrow token representing an outbound transmission in progress.
///
/// Holding `Transmit<'_, A, S>` borrows the [`MasterCore`], statically preventing `handle_input` or
/// another `poll` while a write is underway. Call [`Self::sent`] once the write completes, or fail
/// the task with [`MasterCore::fail`] if the write fails. Dropping `Transmit` without calling
/// [`Self::sent`] leaves the transmission staged, so the next `poll` offers it again.
#[must_use]
pub(super) struct Transmit<'a, A: MasterApplication, S: Completions> {
    outbound: Outbound<'a>,
    phase: &'a mut Phase<A, S>,
    associations: &'a mut AssociationMap<A, S>,
}

impl<'a, A: MasterApplication, S: Completions> Transmit<'a, A, S> {
    /// The payload to write to the transport.
    pub(super) fn outbound(&self) -> Outbound<'a> {
        self.outbound
    }

    /// The tracing span of the task that transmits, or none
    pub(super) fn span(&self) -> tracing::Span {
        self.phase.span().clone()
    }

    /// Commit the state transition once the write completes at `now`, which starts the wait for
    /// a response.
    pub(super) fn sent(self, now: Now) {
        self.associations.enter(now);
        self.phase.sent(self.associations);
    }
}
