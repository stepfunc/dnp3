// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::future::Future;

use tracing::Instrument;

use super::context::SessionContext;
use super::response::Slots;
use super::state::{
    ConfirmWaitInfo, ExpectedConfirm, FragmentType, Intake, KeepAlive, ResponseKind,
    ResponseSeries, SolConfirmWait, UnsolConfirmWait, UnsolicitedState, UnsolicitedWaitKind,
};
use crate::app::{FunctionCode, ResponseHeader, Sequence};
use crate::decode::AppDecodeLevel;
use crate::driver::token::PollOutcome;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::BroadcastAction;
use crate::outstation::traits::OutstationApplication;
use crate::transport::reader::{Receiver, Stack};
use crate::transport::writer::Transmission;
use crate::transport::{FragmentAddr, Outbound};
use crate::util::clock::MonotonicTime;

/// Encapsulated outstation application-layer phase state machine.
///
/// All phase reads and transitions live in this module.
pub(super) struct Phase {
    state: State,
}

impl Phase {
    pub(super) fn idle() -> Self {
        Self {
            state: State::Waiting(Waiting::Idle),
        }
    }

    pub(super) fn reset(&mut self) {
        self.state = State::Waiting(Waiting::Idle);
    }

    pub(super) fn confirm_wait_info(&self) -> Option<ConfirmWaitInfo> {
        match &self.state {
            State::Waiting(waiting) => waiting.confirm_wait_info(),
            State::Staged(staged) => staged.kind.confirm_wait_info(),
            State::InFlight => None,
        }
    }

    /// Where the staged transmission has got, if one is staged
    #[cfg(test)]
    pub(super) fn transmission(&self) -> Option<Transmission> {
        match &self.state {
            State::Staged(staged) => Some(staged.frames),
            State::Waiting(_) | State::InFlight => None,
        }
    }

    /// When the wait the phase is in ends: a confirm's deadline, or, while idle, when its next
    /// timer is due, if that is still ahead. Changes nothing
    pub(super) fn deadline<A: OutstationApplication, D: DatabaseAccess>(
        &self,
        ctx: &SessionContext<A, D>,
    ) -> Option<MonotonicTime> {
        match &self.state {
            // a timer that is due stages a transmission, whose write has no deadline either
            State::Waiting(Waiting::Idle) => Waiting::Idle
                .deadline(ctx.state.unsolicited, ctx.keep_alive)
                .filter(|due| !ctx.has_reached(*due)),
            State::Waiting(waiting) => waiting.deadline(ctx.state.unsolicited, ctx.keep_alive),
            State::Staged(_) | State::InFlight => None,
        }
    }

    /// Have `stack` process the frames read so far, then run timers and staged output, and have
    /// `stack` offer the next span of what is staged.
    ///
    /// The frames go first while waiting, before any timer runs, so a confirm that was read in
    /// time isn't lost to a timeout noticed by a poll that comes late. A staged transmission goes
    /// before them. A phase left in flight by a dropped `input` is recovered before either, so
    /// what was read with the input it dropped isn't left behind.
    ///
    /// A returned [`PollOutcome::Transmit`] leaves its transmission staged, until
    /// [`Self::written`] commits the post-send phase once its last span is written. Until then,
    /// the next `poll` offers the same transmission from where it got, unless [`Self::reset`]
    /// discards it first.
    pub(super) fn poll<A: OutstationApplication, D: DatabaseAccess>(
        &mut self,
        slots: &mut Slots,
        stack: &mut Stack,
        ctx: &mut SessionContext<A, D>,
    ) -> PollOutcome {
        let active = self.begin(slots, ctx);
        if let Active::Waiting(_) = active {
            if let Some(outcome) = PollOutcome::received(stack) {
                self.state = active.into();
                return outcome;
            }
        }
        let waiting = match active.on_poll(slots, ctx) {
            Active::Waiting(waiting) => waiting,
            Active::Staged(mut staged) => {
                let offered = match staged.kind.outbound(slots, ctx.destination) {
                    Some(outbound) => stack
                        .offer(&mut staged.frames, outbound)
                        .inspect_err(|err| {
                            tracing::error!("unable to format staged transmission: {err}");
                        })
                        .ok(),
                    None => {
                        tracing::error!("staged response missing from slot");
                        None
                    }
                };
                if let Some(frame) = offered {
                    self.state = State::Staged(staged);
                    return PollOutcome::Transmit(frame);
                }
                // unreachable: a staged response is in its slot, and a frame of it fits the
                // formatter's buffer. The transmission is dropped, and the frames that `stack`
                // wasn't asked to process while it was staged go before the wait
                let waiting = staged.kind.unstage();
                if let Some(outcome) = PollOutcome::received(stack) {
                    self.state = State::Waiting(waiting);
                    return outcome;
                }
                waiting
            }
        };
        let outcome = PollOutcome::Wait(waiting.deadline(ctx.state.unsolicited, ctx.keep_alive));
        self.state = State::Waiting(waiting);
        outcome
    }

    /// Process the fragment or link-layer message `receiver` has ready, if any, leaving `self` in
    /// [`State::InFlight`] while awaiting callbacks. It's taken when the future is first polled.
    ///
    /// Input arrives only while waiting, so a processed input stages whatever answers it, and an
    /// ignored one leaves the phase waiting. The future logs in `span`, the span of the confirm
    /// awaited, if any.
    pub(super) fn input<'a, A: OutstationApplication, D: DatabaseAccess>(
        &'a mut self,
        slots: &'a mut Slots,
        ctx: &'a mut SessionContext<A, D>,
        receiver: &'a mut Receiver,
        app_decode_level: AppDecodeLevel,
        span: tracing::Span,
    ) -> impl Future<Output = ()> + 'a {
        async move {
            let Some(input) = receiver.pop() else {
                return;
            };
            let waiting = self.begin(slots, ctx).into_waiting();
            let next = match ctx.receive(input, app_decode_level) {
                Some(intake) => Active::on_input(waiting, slots, ctx, intake).await,
                None => Active::Waiting(waiting),
            };
            self.state = next.into();
        }
        .instrument(span)
    }

    /// The span [`Self::poll`] returned was written at `now`. Returns true while the transmission
    /// continues; after its last span, commits the post-send transition. The phase stays staged
    /// until then.
    pub(super) fn written<A: OutstationApplication, D: DatabaseAccess>(
        &mut self,
        ctx: &mut SessionContext<A, D>,
        now: MonotonicTime,
    ) -> bool {
        let State::Staged(staged) = &mut self.state else {
            return false;
        };
        if let Some(next) = staged.frames.written() {
            staged.frames = next;
            return true;
        }
        let kind = staged.kind;
        ctx.enter(now);
        self.state = State::Waiting(kind.on_sent(ctx));
        false
    }

    /// Take the active phase out, leaving [`State::InFlight`] in place. If a previous `input` was
    /// dropped while in flight, reset per-connection state and the database before proceeding.
    fn begin<A: OutstationApplication, D: DatabaseAccess>(
        &mut self,
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
    ) -> Active {
        match core::mem::replace(&mut self.state, State::InFlight) {
            State::Waiting(waiting) => Active::Waiting(waiting),
            State::Staged(staged) => Active::Staged(staged),
            State::InFlight => {
                tracing::warn!("recovering outstation core after abandoned operation");
                slots.clear();
                ctx.reset();
                Active::Waiting(Waiting::Idle)
            }
        }
    }
}

/// A staged transmission and how far its spans have got. It stays in the phase while its spans
/// are written, until [`Phase::written`] commits it after the last one.
#[derive(Copy, Clone, Debug)]
struct Staged {
    kind: StagedState,
    frames: Transmission,
}

impl Staged {
    /// a transmission of `kind` that hasn't started
    fn new(kind: StagedState) -> Self {
        Self {
            kind,
            frames: Transmission::START,
        }
    }
}

/// A staged transmission paired with the phase it was staged from: which slot it sends, where to,
/// and what sending it commits
#[derive(Copy, Clone, Debug)]
enum StagedState {
    Idle(IdleTx),
    SolWait(SolConfirmWait, FragmentAddr),
    UnsolWait(UnsolConfirmWait, UnsolTx),
}

impl StagedState {
    /// Resolve the staged transmission into its outbound payload from `slots`.
    fn outbound<'a>(self, slots: &'a Slots, default_dest: FragmentAddr) -> Option<Outbound<'a>> {
        let (destination, bytes) = match self {
            Self::Idle(IdleTx::Solicited(sol)) | Self::UnsolWait(_, UnsolTx::Solicited(sol)) => {
                (sol.to, slots.sol.ready()?)
            }
            Self::SolWait(_, to) => (to, slots.sol.ready()?),
            Self::Idle(IdleTx::Unsolicited { .. }) | Self::UnsolWait(_, UnsolTx::Retry) => {
                (default_dest, slots.unsol.as_ref()?.ready()?)
            }
            Self::Idle(IdleTx::Transient(to)) | Self::UnsolWait(_, UnsolTx::Transient(to)) => {
                (to, slots.transient.as_slice())
            }
            Self::Idle(IdleTx::LinkStatus) => {
                return Some(Outbound::LinkStatusRequest {
                    destination: default_dest,
                });
            }
        };
        Some(Outbound::Fragment { destination, bytes })
    }

    /// Drop the staged transmission while keeping the active wait phase.
    fn unstage(self) -> Waiting {
        match self {
            Self::Idle(_) => Waiting::Idle,
            Self::SolWait(wait, _) => Waiting::SolConfirmWait(wait),
            Self::UnsolWait(wait, _) => Waiting::UnsolConfirmWait(wait),
        }
    }

    fn confirm_wait_info(self) -> Option<ConfirmWaitInfo> {
        self.unstage().confirm_wait_info()
    }

    /// Commit the post-send transition once this transmission finishes writing.
    fn on_sent<A: OutstationApplication, D: DatabaseAccess>(
        self,
        ctx: &mut SessionContext<A, D>,
    ) -> Waiting {
        let confirm_deadline = ctx.deadline(ctx.config.confirm_timeout.into());
        match self {
            Self::Idle(IdleTx::Solicited(SolTx {
                awaits: Some(series),
                ..
            })) => {
                ctx.application.on_solicited_confirm_wait(series.ecsn);
                Waiting::SolConfirmWait(SolConfirmWait {
                    series,
                    deadline: confirm_deadline,
                })
            }
            Self::Idle(IdleTx::Unsolicited { seq, kind }) => {
                ctx.application.on_unsolicited_confirm_wait(seq);
                Waiting::UnsolConfirmWait(UnsolConfirmWait {
                    seq,
                    deadline: confirm_deadline,
                    solicited: None,
                    kind,
                })
            }
            Self::Idle(IdleTx::LinkStatus) => {
                ctx.keep_alive.on_activity(ctx.now);
                Waiting::Idle
            }
            Self::Idle(IdleTx::Solicited(SolTx { awaits: None, .. }) | IdleTx::Transient(_)) => {
                Waiting::Idle
            }

            Self::SolWait(mut wait, _) => {
                wait.deadline = confirm_deadline;
                Waiting::SolConfirmWait(wait)
            }

            Self::UnsolWait(mut wait, UnsolTx::Solicited(sol)) => {
                wait.solicited = sol.awaits.map(|series| ExpectedConfirm {
                    ecsn: series.ecsn,
                    deadline: confirm_deadline,
                });
                Waiting::UnsolConfirmWait(wait)
            }
            Self::UnsolWait(wait, UnsolTx::Transient(_)) => Waiting::UnsolConfirmWait(wait),
            Self::UnsolWait(mut wait, UnsolTx::Retry) => {
                wait.deadline = confirm_deadline;
                Waiting::UnsolConfirmWait(wait)
            }
        }
    }
}

/// Result of handling an accepted request in [`SessionContext::accept_request`].
pub(super) enum Answer {
    /// A solicited response was published in `sol` and is ready to send.
    Respond(SolTx),
    /// Valid request with no response (e.g., `*_NO_ACK`, or repeat of one).
    Silent,
    /// A broadcast request was processed with no response.
    Broadcast(BroadcastAction),
}

/// A solicited response published in `sol`, ready to transmit to `to`.
///
/// Fields are private so `awaits` is always derived from the published response header.
#[derive(Copy, Clone, Debug)]
pub(super) struct SolTx {
    to: FragmentAddr,
    awaits: Option<ResponseSeries>,
}

impl SolTx {
    pub(super) fn new(to: FragmentAddr, header: ResponseHeader) -> Self {
        Self {
            to,
            awaits: ResponseSeries::awaited_by(header),
        }
    }
}

/// Active (non-in-flight) protocol phase.
enum Active {
    Waiting(Waiting),
    Staged(Staged),
}

impl Active {
    /// Run timers and staged output, leaving any already-staged transmission intact.
    fn on_poll<A: OutstationApplication, D: DatabaseAccess>(
        self,
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
    ) -> Self {
        let waiting = match self {
            Self::Staged(staged) => return Self::Staged(staged),
            Self::Waiting(waiting) => waiting,
        };

        match waiting {
            Waiting::SolConfirmWait(wait) => {
                if !ctx.has_reached(wait.deadline) {
                    return Self::sol_wait(wait);
                }
                ctx.application
                    .on_solicited_confirm_timeout(wait.series.ecsn);
                tracing::warn!("confirm timeout");
                ctx.db.with_database(|db| db.reset());
                Self::idle_poll(slots, ctx)
            }

            Waiting::UnsolConfirmWait(wait) => {
                if !ctx.has_reached(wait.deadline) {
                    return Self::unsol_wait(wait);
                }
                Self::unsol_confirm_timeout(wait, slots, ctx)
            }

            Waiting::Idle => Self::idle_poll(slots, ctx),
        }
    }

    /// The wait phase, dropping any staged transmission
    fn into_waiting(self) -> Waiting {
        match self {
            Self::Waiting(waiting) => waiting,
            Self::Staged(staged) => staged.kind.unstage(),
        }
    }

    /// Process one incoming fragment or link-layer message from the wait phase `waiting`.
    async fn on_input<A: OutstationApplication, D: DatabaseAccess>(
        waiting: Waiting,
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
        intake: Intake<'_>,
    ) -> Self {
        match waiting {
            Waiting::Idle => Self::idle_input(slots, ctx, intake).await,
            Waiting::SolConfirmWait(wait) => Self::sol_wait_input(wait, slots, ctx, intake).await,
            Waiting::UnsolConfirmWait(wait) => {
                Self::unsol_wait_input(wait, slots, ctx, intake).await
            }
        }
    }

    fn idle_poll<A: OutstationApplication, D: DatabaseAccess>(
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
    ) -> Self {
        // Priority order in Idle: deferred READ -> keep-alive -> unsolicited.
        // Keep-alive runs before unsolicited so an unconfirmed NULL unsolicited loop cannot starve
        // link status requests between confirm waits.
        if let Some(sol) = ctx.stage_deferred_read(&mut slots.sol) {
            return Self::stage_idle(IdleTx::Solicited(sol));
        }

        if ctx.keep_alive.is_due(ctx.now) {
            return Self::stage_idle(IdleTx::LinkStatus);
        }

        if let Some(unsol) = &mut slots.unsol {
            if let Some((seq, kind)) = ctx.stage_unsolicited(unsol) {
                return Self::stage_idle(IdleTx::Unsolicited { seq, kind });
            }
        }

        Self::idle()
    }

    fn unsol_confirm_timeout<A: OutstationApplication, D: DatabaseAccess>(
        wait: UnsolConfirmWait,
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
    ) -> Self {
        match wait.kind {
            UnsolicitedWaitKind::Null => {
                ctx.application
                    .on_unsolicited_confirm_timeout(wait.seq, false);
                ctx.db.with_database(|db| db.reset());
                ctx.state.unsolicited = UnsolicitedState::NullRequired;
                Self::idle_poll(slots, ctx)
            }
            UnsolicitedWaitKind::Events { mut retries } => {
                let retry = !ctx.state.deferred_read.is_set() && retries.decrement();
                ctx.application
                    .on_unsolicited_confirm_timeout(wait.seq, retry);
                if retry {
                    let wait = UnsolConfirmWait {
                        kind: UnsolicitedWaitKind::Events { retries },
                        ..wait
                    };
                    return Self::stage_unsol(wait, UnsolTx::Retry);
                }

                ctx.db.with_database(|db| db.reset());
                ctx.state.unsolicited = UnsolicitedState::Ready {
                    retry_at: Some(ctx.new_unsolicited_retry_deadline()),
                };
                Self::idle_poll(slots, ctx)
            }
        }
    }

    async fn idle_input<A: OutstationApplication, D: DatabaseAccess>(
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
        intake: Intake<'_>,
    ) -> Self {
        match intake {
            Intake::UnknownFunction(from, seq) => {
                // Unknown function is not a valid request, so `on_request_from_idle` is not
                // called.
                ctx.stage_unknown_function(&mut slots.transient, seq);
                Self::stage_idle(IdleTx::Transient(from))
            }
            Intake::Confirm(_, header) => {
                ctx.application.on_request_from_idle(header);
                let kind = if header.control.uns {
                    "unsolicited"
                } else {
                    "solicited"
                };
                tracing::warn!(
                    "ignoring {kind} CONFIRM from idle state with seq: {}",
                    header.control.seq.value()
                );
                Self::idle()
            }
            Intake::Request(received) => {
                ctx.application.on_request_from_idle(received.header);
                match ctx.accept_request(&mut slots.sol, received).await {
                    Answer::Respond(sol) => Self::stage_idle(IdleTx::Solicited(sol)),
                    Answer::Silent | Answer::Broadcast(_) => Self::idle(),
                }
            }
        }
    }

    async fn sol_wait_input<A: OutstationApplication, D: DatabaseAccess>(
        wait: SolConfirmWait,
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
        intake: Intake<'_>,
    ) -> Self {
        match intake {
            Intake::Confirm(from, header) => {
                let seq = header.control.seq;
                if header.control.uns {
                    ctx.application.on_unexpected_confirm(true, seq);
                    tracing::warn!("ignoring unsolicited confirm with seq: {}", seq.value());
                    return Self::sol_wait(wait);
                }
                if seq != wait.series.ecsn {
                    ctx.application
                        .on_wrong_solicited_confirm_seq(wait.series.ecsn, seq);
                    tracing::warn!(
                        "ignoring confirm with wrong sequence number: {}",
                        seq.value()
                    );
                    return Self::sol_wait(wait);
                }

                ctx.application.on_solicited_confirmed(wait.series.ecsn);
                ctx.state.broadcast.confirmed(ResponseKind::Solicited);
                ctx.clear_written_events().await;

                if wait.series.fin {
                    return Self::idle();
                }

                // Format the next response in the multi-fragment series.
                let mut next_seq = wait.series.ecsn;
                next_seq.increment();
                let sol = ctx.next_read_fragment(&mut slots.sol, from, next_seq);
                match sol.awaits {
                    Some(series) => Self::stage_sol(
                        SolConfirmWait {
                            series,
                            deadline: wait.deadline,
                        },
                        sol.to,
                    ),
                    None => Self::stage_idle(IdleTx::Solicited(sol)),
                }
            }
            Intake::Request(received)
                if matches!(received.fragment, FragmentType::RepeatRead(_, _)) =>
            {
                Self::stage_sol(wait, received.info.addr)
            }
            intake @ (Intake::UnknownFunction(..) | Intake::Request(_)) => {
                ctx.application.on_solicited_confirm_wait_new_request();
                tracing::info!("aborting solicited response due to new request");
                ctx.db.with_database(|db| db.reset());
                Self::idle_input(slots, ctx, intake).await
            }
        }
    }

    async fn unsol_wait_input<A: OutstationApplication, D: DatabaseAccess>(
        mut wait: UnsolConfirmWait,
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
        intake: Intake<'_>,
    ) -> Self {
        match intake {
            Intake::UnknownFunction(from, seq) => {
                // Like a new request, it ends the wait for a solicited confirm. Its IIN2.0 answer
                // isn't the response to a valid request, so the outstation doesn't wait for its
                // confirm.
                wait.solicited = None;
                ctx.stage_unknown_function(&mut slots.transient, seq);
                Self::stage_unsol(wait, UnsolTx::Transient(from))
            }
            Intake::Confirm(_, header) => {
                let seq = header.control.seq;
                if header.control.uns {
                    if seq == wait.seq {
                        ctx.state.broadcast.confirmed(ResponseKind::Unsolicited);
                        ctx.application.on_unsolicited_confirmed(seq);
                        if matches!(wait.kind, UnsolicitedWaitKind::Events { .. }) {
                            ctx.clear_written_events().await;
                        }
                        ctx.state.unsolicited = UnsolicitedState::Ready { retry_at: None };
                        return Self::idle();
                    }
                    tracing::warn!(
                        "ignoring unsolicited confirm with wrong sequence number ({})",
                        seq.value()
                    );
                } else {
                    // IEEE 1815-2012 Table 6-1 rows 20, 21 and 30: only the expected confirm,
                    // before its timeout.
                    wait.solicited
                        .take_if(|expected| ctx.has_reached(expected.deadline));
                    if wait
                        .solicited
                        .take_if(|expected| expected.ecsn == seq)
                        .is_some()
                    {
                        ctx.state.broadcast.confirmed(ResponseKind::Solicited);
                    } else {
                        tracing::warn!("ignoring solicited confirm with seq: {}", seq.value());
                    }
                }
                Self::unsol_wait(wait)
            }
            Intake::Request(received) => {
                let function = received.header.function;
                let direct = matches!(received.fragment, FragmentType::NewNonRead { .. });

                // Table 6-1 rows 24-29: a request ends the wait for a solicited confirm; if the
                // answer asks for one, `on_sent` arms it again.
                wait.solicited = None;

                if let FragmentType::NewRead(hash, objects)
                | FragmentType::RepeatRead(hash, objects) = received.fragment
                {
                    ctx.defer_read(hash, received.header.control.seq, received.info, objects);
                    return Self::unsol_wait(wait);
                }

                let answer = ctx.accept_request(&mut slots.sol, received).await;

                // TB2015-002a rule 15: a direct or processed broadcast DISABLE_UNSOLICITED stops
                // retries for the active unsolicited wait.
                let stop_retries = function == FunctionCode::DisableUnsolicited
                    && (direct || matches!(answer, Answer::Broadcast(BroadcastAction::Processed)));
                if stop_retries {
                    wait.kind.stop_retries();
                }

                match answer {
                    Answer::Respond(sol) => Self::stage_unsol(wait, UnsolTx::Solicited(sol)),
                    Answer::Silent | Answer::Broadcast(_) => Self::unsol_wait(wait),
                }
            }
        }
    }

    fn idle() -> Self {
        Self::Waiting(Waiting::Idle)
    }

    fn sol_wait(wait: SolConfirmWait) -> Self {
        Self::Waiting(Waiting::SolConfirmWait(wait))
    }

    fn unsol_wait(wait: UnsolConfirmWait) -> Self {
        Self::Waiting(Waiting::UnsolConfirmWait(wait))
    }

    fn stage_idle(tx: IdleTx) -> Self {
        Self::Staged(Staged::new(StagedState::Idle(tx)))
    }

    fn stage_sol(wait: SolConfirmWait, to: FragmentAddr) -> Self {
        Self::Staged(Staged::new(StagedState::SolWait(wait, to)))
    }

    fn stage_unsol(wait: UnsolConfirmWait, tx: UnsolTx) -> Self {
        Self::Staged(Staged::new(StagedState::UnsolWait(wait, tx)))
    }
}

enum State {
    Waiting(Waiting),
    Staged(Staged),
    /// Placeholder while [`Phase::input`] owns the active phase. Observed at entry to `poll` or
    /// `input`, it means that `input` was dropped without completing and per-connection state plus
    /// the database must be reset.
    InFlight,
}

impl From<Active> for State {
    fn from(active: Active) -> Self {
        match active {
            Active::Waiting(waiting) => Self::Waiting(waiting),
            Active::Staged(staged) => Self::Staged(staged),
        }
    }
}

/// Phase with no transmission staged: waiting on input, timers, or database updates.
enum Waiting {
    Idle,
    SolConfirmWait(SolConfirmWait),
    UnsolConfirmWait(UnsolConfirmWait),
}

impl Waiting {
    fn confirm_wait_info(&self) -> Option<ConfirmWaitInfo> {
        match *self {
            Self::Idle => None,
            Self::SolConfirmWait(wait) => Some(ConfirmWaitInfo::Solicited(wait.series.ecsn)),
            Self::UnsolConfirmWait(wait) => Some(ConfirmWaitInfo::Unsolicited(wait.seq)),
        }
    }

    /// Next timer deadline relevant while waiting.
    fn deadline(
        &self,
        unsolicited: UnsolicitedState,
        keep_alive: KeepAlive,
    ) -> Option<MonotonicTime> {
        match *self {
            Self::SolConfirmWait(wait) => Some(wait.deadline),
            Self::UnsolConfirmWait(wait) => Some(wait.deadline),
            Self::Idle => {
                let unsol = match unsolicited {
                    UnsolicitedState::Ready { retry_at } => retry_at,
                    UnsolicitedState::Disabled | UnsolicitedState::NullRequired => None,
                };
                match (unsol, keep_alive.next_deadline()) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                }
            }
        }
    }
}

#[derive(Copy, Clone, Debug)]
enum IdleTx {
    Solicited(SolTx),
    Transient(FragmentAddr),
    Unsolicited {
        seq: Sequence,
        kind: UnsolicitedWaitKind,
    },
    LinkStatus,
}

#[derive(Copy, Clone, Debug)]
enum UnsolTx {
    Solicited(SolTx),
    Transient(FragmentAddr),
    Retry,
}
