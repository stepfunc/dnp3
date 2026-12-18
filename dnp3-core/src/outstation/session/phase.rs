// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::future::Future;

use super::context::SessionContext;
use super::response::Slots;
use super::state::{
    ConfirmWaitInfo, ExpectedConfirm, FragmentType, Intake, KeepAlive, Received, ResponseKind,
    ResponseSeries, SolConfirmWait, UnsolConfirmWait, UnsolicitedState, UnsolicitedWaitKind,
};
use super::station::StationSpan;
use crate::app::parse::parser::HeaderCollection;
use crate::app::{FunctionCode, Iin2, RequestHeader, ResponseHeader, Sequence};
use crate::decode::AppDecodeLevel;
use crate::driver::token::PollOutcome;
use crate::fmt::Instrument;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::BroadcastAction;
use crate::outstation::traits::OutstationApplication;
use crate::transport::reader::Stack;
use crate::transport::writer::Transmission;
use crate::transport::{Fragment, FragmentAddr, Outbound};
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

    /// Recover a phase that a dropped `input` left in flight, then have `stack` offer the next
    /// span of the transmission staged, if any, from the station of `ctx`.
    ///
    /// A returned [`PollOutcome::Transmit`] leaves its transmission staged, until
    /// [`Self::written`] commits the post-send phase once its last span is written. Until then,
    /// this offers the same transmission from where it got, unless [`Self::reset`] discards it
    /// first. Returns `None` once the phase is waiting.
    pub(super) fn offer_staged<A: OutstationApplication, D: DatabaseAccess>(
        &mut self,
        slots: &mut Slots,
        stack: &mut Stack,
        ctx: &mut SessionContext<A, D>,
    ) -> Option<PollOutcome> {
        let active = self.begin(slots, ctx);
        self.offer(active, slots, stack, ctx)
    }

    /// Run the timers and idle work of a waiting phase, with the channel's `keep_alive`, and have
    /// `stack` offer the first span of what that stages, as [`Self::offer_staged`] offers the
    /// next. Returns `None` when nothing is staged.
    ///
    /// The channel has its stack process the frames read so far before this runs, so a confirm
    /// that was read in time isn't lost to a timeout noticed by a poll that comes late.
    pub(super) fn run_timers<A: OutstationApplication, D: DatabaseAccess>(
        &mut self,
        slots: &mut Slots,
        stack: &mut Stack,
        ctx: &mut SessionContext<A, D>,
        keep_alive: &KeepAlive,
    ) -> Option<PollOutcome> {
        let active = self.begin(slots, ctx).on_poll(slots, ctx, keep_alive);
        self.offer(active, slots, stack, ctx)
    }

    /// The next timer deadline of a waiting phase, with the channel's `keep_alive`
    pub(super) fn deadline<A: OutstationApplication, D: DatabaseAccess>(
        &self,
        ctx: &SessionContext<A, D>,
        keep_alive: &KeepAlive,
    ) -> Option<MonotonicTime> {
        match &self.state {
            State::Waiting(waiting) => waiting.deadline(ctx, keep_alive),
            State::Staged(_) | State::InFlight => None,
        }
    }

    /// Put back the phase `active` if it's waiting; otherwise have `stack` offer the next span of
    /// its transmission, keeping it staged, or drop it and wait if it can't be formatted
    fn offer<A: OutstationApplication, D: DatabaseAccess>(
        &mut self,
        active: Active,
        slots: &Slots,
        stack: &mut Stack,
        ctx: &SessionContext<A, D>,
    ) -> Option<PollOutcome> {
        let mut staged = match active {
            Active::Waiting(waiting) => {
                self.state = State::Waiting(waiting);
                return None;
            }
            Active::Staged(staged) => staged,
        };
        let offered = match staged.kind.outbound(slots, ctx.destination) {
            Some(outbound) => stack
                .offer(&mut staged.frames, ctx.config.address, outbound)
                .inspect_err(|err| {
                    error!("unable to format staged transmission: {err}");
                })
                .ok(),
            None => {
                error!("staged response missing from slot");
                None
            }
        };
        match offered {
            Some(frame) => {
                self.state = State::Staged(staged);
                Some(PollOutcome::Transmit(frame))
            }
            // unreachable: a staged response is in its slot, and a frame of it fits the
            // formatter's buffer. The transmission is dropped
            None => {
                self.state = State::Waiting(staged.kind.unstage());
                None
            }
        }
    }

    /// Process `fragment`, a request or confirm for the station of `ctx`, leaving `self` in
    /// [`State::InFlight`] while awaiting callbacks. A fragment from the master restarts the
    /// channel's `keep_alive`.
    ///
    /// Input arrives only while waiting, so a processed input stages whatever answers it, and an
    /// ignored one leaves the phase waiting. The future logs in the station's `span`: in the span
    /// of the confirm the phase awaits, if any, and once a request ends the wait, or in idle, in
    /// the span of the station's address alone.
    ///
    /// `fragment` is borrowed from the future of `Input::handle`, which holds it for every station
    /// it's sent to, so this future doesn't hold a copy.
    // an `async fn` would add 32 bytes to the future of `Input::handle`
    pub(super) fn input<'a, A: OutstationApplication, D: DatabaseAccess>(
        &'a mut self,
        slots: &'a mut Slots,
        ctx: &'a mut SessionContext<A, D>,
        keep_alive: &'a mut KeepAlive,
        fragment: &'a Fragment<'a>,
        app_decode_level: AppDecodeLevel,
        span: &'a StationSpan,
    ) -> impl Future<Output = ()> + 'a {
        async move {
            let (waiting, intake) = span.wait().in_scope(|| {
                let waiting = self.begin(slots, ctx).into_waiting();
                (
                    waiting,
                    ctx.receive(*fragment, keep_alive, app_decode_level),
                )
            });
            let Some(intake) = intake else {
                self.state = State::Waiting(waiting);
                return;
            };
            let next = match Active::on_input(waiting, slots, ctx, intake)
                .instrument(span.wait())
                .await
            {
                Handled::Done(next) => next,
                Handled::Idle(intake) => {
                    Active::idle_input(slots, ctx, intake)
                        .instrument(span.address.clone())
                        .await
                }
            };
            self.state = next.into();
        }
    }

    /// The span [`Self::offer_staged`] or [`Self::run_timers`] offered was written at `now`.
    /// Returns true while the transmission continues; after its last span, commits the post-send
    /// transition, which restarts the channel's `keep_alive` after a link status request. The
    /// phase stays staged until then.
    pub(super) fn written<A: OutstationApplication, D: DatabaseAccess>(
        &mut self,
        ctx: &mut SessionContext<A, D>,
        keep_alive: &mut KeepAlive,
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
        self.state = State::Waiting(kind.on_sent(ctx, keep_alive));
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
                warn!("recovering outstation core after abandoned operation");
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
        keep_alive: &mut KeepAlive,
    ) -> Waiting {
        let confirm_deadline = ctx.config.confirm_timeout.deadline(ctx.now);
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
                keep_alive.on_activity(ctx.now);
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
    /// A request was rejected with nothing in it run (over budget, or objects that don't parse),
    /// and is answered with the solicited response in `sol` if its function responds.
    Rejected(Option<SolTx>),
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

/// What [`Active::on_input`] leaves its caller
enum Handled<'a> {
    /// the next phase
    Done(Active),
    /// an intake to handle as in idle, in the span of the station's address
    Idle(Intake<'a>),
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
        keep_alive: &KeepAlive,
    ) -> Self {
        let waiting = match self {
            Self::Staged(staged) => return Self::Staged(staged),
            Self::Waiting(waiting) => waiting,
        };

        match waiting {
            Waiting::SolConfirmWait(wait) => {
                if !ctx.has_reached(wait.deadline) {
                    ctx.track_unsolicited_hold();
                    return Self::sol_wait(wait);
                }
                ctx.application
                    .on_solicited_confirm_timeout(wait.series.ecsn);
                warn!("confirm timeout");
                ctx.reset_database();
                Self::idle_poll(slots, ctx, keep_alive)
            }

            Waiting::UnsolConfirmWait(mut wait) => {
                // after the frames read, so a confirm read before its timeout still counts
                wait.solicited
                    .take_if(|expected| ctx.has_reached(expected.deadline));
                if !ctx.has_reached(wait.deadline) {
                    ctx.track_unsolicited_hold();
                    return Self::unsol_wait(wait);
                }
                Self::unsol_confirm_timeout(wait, slots, ctx, keep_alive)
            }

            Waiting::Idle => Self::idle_poll(slots, ctx, keep_alive),
        }
    }

    /// The wait phase, dropping any staged transmission
    fn into_waiting(self) -> Waiting {
        match self {
            Self::Waiting(waiting) => waiting,
            Self::Staged(staged) => staged.kind.unstage(),
        }
    }

    /// Process one incoming fragment or link-layer message from the wait phase `waiting`, or
    /// return the intake to handle as in idle: all of it in idle, and a request that ends the
    /// solicited confirm wait, which this reports before it returns the wait's events to the
    /// buffer
    async fn on_input<'a, A: OutstationApplication, D: DatabaseAccess>(
        waiting: Waiting,
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
        intake: Intake<'a>,
    ) -> Handled<'a> {
        match waiting {
            Waiting::Idle => Handled::Idle(intake),
            Waiting::SolConfirmWait(wait) => match intake {
                Intake::Confirm(from, header) => {
                    Handled::Done(Self::sol_wait_confirm(wait, slots, ctx, from, header).await)
                }
                // A structural pattern, not a `matches!` guard: a guard adds 128 bytes to the
                // `Input::handle` future, which the budget test doesn't catch
                Intake::Request(Received {
                    fragment: FragmentType::RepeatRead(..),
                    info,
                    ..
                }) => Handled::Done(Self::stage_sol(wait, info.addr)),
                intake @ (Intake::UnknownFunction(..) | Intake::Request(_)) => {
                    ctx.application.on_solicited_confirm_wait_new_request();
                    info!("aborting solicited response due to new request");
                    ctx.reset_database();
                    Handled::Idle(intake)
                }
            },
            Waiting::UnsolConfirmWait(wait) => Handled::Done(match intake {
                Intake::UnknownFunction(from, seq) => {
                    Self::unsol_wait_unknown_function(wait, slots, ctx, from, seq)
                }
                Intake::Confirm(_, header) => {
                    Self::unsol_wait_confirm(wait, slots, ctx, header).await
                }
                Intake::Request(received) => {
                    Self::unsol_wait_request(wait, slots, ctx, received).await
                }
            }),
        }
    }

    /// The idle work, where only the station the channel's `keep_alive` names sends link status
    /// requests
    fn idle_poll<A: OutstationApplication, D: DatabaseAccess>(
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
        keep_alive: &KeepAlive,
    ) -> Self {
        // Priority order in Idle: deferred READ -> keep-alive -> unsolicited.
        // Keep-alive runs before unsolicited so an unconfirmed NULL unsolicited loop cannot starve
        // link status requests between confirm waits.
        if let Some(sol) = ctx.stage_deferred_read(&mut slots.sol) {
            return Self::stage_idle(IdleTx::Solicited(sol));
        }

        if keep_alive.is_due(ctx.config.address, ctx.now) {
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
        keep_alive: &KeepAlive,
    ) -> Self {
        match wait.kind {
            UnsolicitedWaitKind::Null => {
                ctx.application
                    .on_unsolicited_confirm_timeout(wait.seq, false);
                ctx.reset_database();
                ctx.state.unsolicited = UnsolicitedState::NullRequired;
                Self::idle_poll(slots, ctx, keep_alive)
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

                ctx.reset_database();
                ctx.state.unsolicited =
                    UnsolicitedState::RetryDelay(ctx.new_unsolicited_retry_deadline());
                Self::idle_poll(slots, ctx, keep_alive)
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
                warn!(
                    "ignoring {kind} CONFIRM from idle state with seq: {}",
                    header.control.seq.value()
                );
                Self::idle()
            }
            Intake::Request(received) => {
                ctx.application.on_request_from_idle(received.header);
                match ctx.accept_request(&mut slots.sol, received).await {
                    Answer::Respond(sol) | Answer::Rejected(Some(sol)) => {
                        Self::stage_idle(IdleTx::Solicited(sol))
                    }
                    Answer::Silent | Answer::Broadcast(_) | Answer::Rejected(None) => Self::idle(),
                }
            }
        }
    }

    /// Process a confirm received in the solicited confirm wait `wait`
    async fn sol_wait_confirm<A: OutstationApplication, D: DatabaseAccess>(
        wait: SolConfirmWait,
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
        from: FragmentAddr,
        header: RequestHeader,
    ) -> Self {
        let seq = header.control.seq;
        if header.control.uns {
            ctx.application.on_unexpected_confirm(true, seq);
            warn!("ignoring unsolicited confirm with seq: {}", seq.value());
            return Self::sol_wait(wait);
        }
        if seq != wait.series.ecsn {
            ctx.application
                .on_wrong_solicited_confirm_seq(wait.series.ecsn, seq);
            warn!(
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

    /// A request with an unknown function code in the unsolicited confirm wait `wait`. Like a new
    /// request, it ends the wait for a solicited confirm. Its IIN2.0 answer isn't the response to
    /// a valid request, so the outstation doesn't wait for its confirm.
    fn unsol_wait_unknown_function<A: OutstationApplication, D: DatabaseAccess>(
        mut wait: UnsolConfirmWait,
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
        from: FragmentAddr,
        seq: Sequence,
    ) -> Self {
        wait.solicited = None;
        ctx.stage_unknown_function(&mut slots.transient, seq);
        Self::stage_unsol(wait, UnsolTx::Transient(from))
    }

    /// Process a confirm received in the unsolicited confirm wait `wait`
    async fn unsol_wait_confirm<A: OutstationApplication, D: DatabaseAccess>(
        mut wait: UnsolConfirmWait,
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
        header: RequestHeader,
    ) -> Self {
        let seq = header.control.seq;
        if !header.control.uns {
            // IEEE 1815-2012 Table 6-1 rows 20, 21 and 30: only the expected confirm, before its
            // timeout, which `on_poll` runs
            if wait
                .solicited
                .take_if(|expected| expected.ecsn == seq)
                .is_some()
            {
                ctx.state.broadcast.confirmed(ResponseKind::Solicited);
            } else {
                warn!("ignoring solicited confirm with seq: {}", seq.value());
            }
            return Self::unsol_wait(wait);
        }
        if seq != wait.seq {
            warn!(
                "ignoring unsolicited confirm with wrong sequence number ({})",
                seq.value()
            );
            return Self::unsol_wait(wait);
        }

        ctx.state.broadcast.confirmed(ResponseKind::Unsolicited);
        ctx.application.on_unsolicited_confirmed(seq);
        match wait.kind {
            // the state the response left: the leftovers of its batch keep the batch's deadline
            UnsolicitedWaitKind::Events { .. } => ctx.clear_written_events().await,
            UnsolicitedWaitKind::Null => ctx.state.unsolicited = UnsolicitedState::Ready,
        }
        // IEEE 1815-2012 Table 6-1 row 2: a READ deferred during the wait is answered on entry
        // to idle, so it's staged here, before a request read with the confirm is processed,
        // which would take its place
        match ctx.stage_deferred_read(&mut slots.sol) {
            Some(sol) => Self::stage_idle(IdleTx::Solicited(sol)),
            None => Self::idle(),
        }
    }

    /// Process a request received in the unsolicited confirm wait `wait`
    // an `async fn` would add 64 bytes to the future of `Input::handle`
    fn unsol_wait_request<'a, A: OutstationApplication, D: DatabaseAccess>(
        mut wait: UnsolConfirmWait,
        slots: &'a mut Slots,
        ctx: &'a mut SessionContext<A, D>,
        received: Received<'a>,
    ) -> impl Future<Output = Self> + 'a {
        async move {
            let function = received.header.function;
            let direct = matches!(received.fragment, FragmentType::NewNonRead { .. });

            // Table 6-1 rows 24-29: a request ends the wait for a solicited confirm; if the
            // answer asks for one, `on_sent` arms it again.
            wait.solicited = None;

            // a READ is admitted when it's deferred, and one that isn't is answered now
            if let FragmentType::NewRead(hash, objects) | FragmentType::RepeatRead(hash, objects) =
                received.fragment
            {
                return Self::unsol_wait_read(wait, slots, ctx, received, hash, objects);
            }

            let answer = ctx.accept_request(&mut slots.sol, received).await;

            // TB2015-002a rule 15: a DISABLE_UNSOLICITED the outstation processed stops retries for
            // the active unsolicited wait whichever object headers it has: a direct one that's a
            // new non-READ request, or a broadcast one that's processed or refused. A direct one
            // rejected over budget, malformed or a repeat doesn't, nor does a broadcast one ignored
            // or rejected over budget.
            let stop_retries = function == FunctionCode::DisableUnsolicited
                && match answer {
                    Answer::Respond(_) | Answer::Silent => direct,
                    Answer::Broadcast(BroadcastAction::Processed | BroadcastAction::Refused) => {
                        true
                    }
                    Answer::Broadcast(_) | Answer::Rejected(_) => false,
                };
            if stop_retries {
                wait.kind.stop_retries();
            }

            match answer {
                Answer::Respond(sol) | Answer::Rejected(Some(sol)) => {
                    Self::stage_unsol(wait, UnsolTx::Solicited(sol))
                }
                Answer::Silent | Answer::Broadcast(_) | Answer::Rejected(None) => {
                    Self::unsol_wait(wait)
                }
            }
        }
    }

    /// Defer a READ, with `hash` and `objects`, received in the unsolicited confirm wait `wait`,
    /// once it's admitted, or answer it now with the rejection
    fn unsol_wait_read<A: OutstationApplication, D: DatabaseAccess>(
        wait: UnsolConfirmWait,
        slots: &mut Slots,
        ctx: &mut SessionContext<A, D>,
        received: Received<'_>,
        hash: u64,
        objects: HeaderCollection<'_>,
    ) -> Self {
        let (to, header) = (received.info.addr, received.header);
        match ctx.admit(objects) {
            Ok(objects) => {
                ctx.defer_read(hash, header.control.seq, received.info, objects);
                Self::unsol_wait(wait)
            }
            Err(_) => match ctx.reject(&mut slots.sol, to, header, hash, Iin2::PARAMETER_ERROR) {
                Some(sol) => Self::stage_unsol(wait, UnsolTx::Solicited(sol)),
                None => Self::unsol_wait(wait),
            },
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

    /// Next timer deadline relevant while waiting, with the channel's `keep_alive`, whose
    /// deadline counts only for the station it names
    fn deadline<A: OutstationApplication, D: DatabaseAccess>(
        &self,
        ctx: &SessionContext<A, D>,
        keep_alive: &KeepAlive,
    ) -> Option<MonotonicTime> {
        match *self {
            Self::SolConfirmWait(wait) => Some(wait.deadline),
            Self::UnsolConfirmWait(wait) => Some(wait.next_deadline()),
            Self::Idle => {
                let unsol = ctx.state.unsolicited.deadline();
                match (unsol, keep_alive.next_deadline(ctx.config.address)) {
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
