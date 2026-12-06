// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::convert::Infallible;
use core::future::Future;

use tracing::Span;

use super::context::SessionContext;
use super::phase::{Phase, PollOutcome};
use super::response::Slots;
use super::state::ConfirmWaitInfo;
use crate::decode::DecodeLevel;
use crate::link::{EndpointAddress, LinkRole};
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::{Database, DatabaseAccess, PreparedDatabase};
use crate::outstation::traits::OutstationApplication;
use crate::phys::PhysAddr;
use crate::transport::real::reader::{ReceiveConfig, Stack};
use crate::transport::real::token::{Core, Input, Output};
#[cfg(test)]
use crate::transport::real::writer::Transmission;
use crate::util::clock::{MonotonicTime, Now};

/// Sans-I/O DNP3 outstation: the application-layer protocol state machine, with its transport and
/// link layers.
///
/// It has no clock: the driver passes the time into each call.
///
/// It communicates in sessions: [`Self::begin_session`] when a connection is up, and
/// [`Self::end_session`] or [`Self::abandon`] when it's gone. Between sessions, and before the
/// first, it sends nothing, discards what is read and waits with no deadline. Beginning a session
/// while one is open ends that one first.
///
/// Dropping the future of [`Input::handle`] while it awaits a callback leaves the core to recover
/// at its next poll, which logs a warning, resets the session's protocol state and re-arms the
/// database, but doesn't reset the stack: input it already received survives, and the read arm
/// yields it next. A standalone driver that wants that input gone ends or abandons the session.
/// The master's core drops its task in progress instead.
pub struct Outstation<A: OutstationApplication, D: DatabaseAccess> {
    phase: Phase,
    slots: Slots,
    stack: Stack,
    ctx: SessionContext<A, D>,
    span: ConfirmSpan,
    /// whether a session is open
    online: bool,
}

impl<A: OutstationApplication, D: DatabaseAccess> core::fmt::Debug for Outstation<A, D> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Outstation").finish_non_exhaustive()
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> Outstation<A, D> {
    /// An outstation over `database`, receiving as `receive` says, whose timers start at `now`,
    /// logging nothing until [`Self::set_decode_level`]
    ///
    /// Unsolicited responses and link status requests go to the configured master at `remote`,
    /// such as the remote of a UDP socket, or [`PhysAddr::NONE`] on a connection with one peer.
    ///
    /// Constructing it never takes the database's access: the limit on the headers a READ selects,
    /// which a deferred READ also holds, was read while the database was owned.
    pub fn new(
        config: &OutstationConfig,
        receive: ReceiveConfig,
        remote: PhysAddr,
        database: PreparedDatabase<D>,
        application: A,
        now: MonotonicTime,
    ) -> Self {
        let (db, max_read_selection) = database.into_parts();
        let role = LinkRole::Outstation {
            self_address: config.self_address,
        };
        Self {
            phase: Phase::idle(),
            slots: Slots::new(config),
            stack: Stack::new(
                receive,
                role,
                config.outstation_address,
                config.rx_buffer_size.value(),
            ),
            ctx: SessionContext::new(config, remote, db, max_read_selection, application, now),
            span: ConfirmSpan::none(),
            online: false,
        }
    }

    /// Log what is sent and received at `level` from now on
    pub fn set_decode_level(&mut self, level: DecodeLevel) {
        self.stack.set_level(level);
    }

    /// Start a communication session with `master`, or the configured master if `None`: the link
    /// address it accepts requests from (unless it responds to any master) and sends unsolicited
    /// responses and link status requests to.
    ///
    /// It drops any transmission staged in an earlier session, even one whose bytes weren't all
    /// written, and anything received in one, so none continues to another master. A session
    /// still open is ended first, as [`Self::end_session`] ends it. Otherwise it doesn't touch the
    /// database: ending or abandoning the last session re-armed it, and taking its lock here would
    /// make a session start wait behind an application's transaction.
    pub fn begin_session(&mut self, master: Option<EndpointAddress>) {
        if self.online {
            self.end_session();
        }
        self.reset_session();
        self.ctx.destination.link = master.unwrap_or(self.ctx.config.master_address);
        self.online = true;
    }

    /// The outstation's own link address
    pub fn outstation_address(&self) -> EndpointAddress {
        self.ctx.config.outstation_address
    }

    /// End the session, whose connection ended: forget its protocol state, what was received and
    /// the reply to it, and the transport sequence, and re-arm the database, so events sent but
    /// not confirmed are sent again in the next session. The outstation has nothing to report, so
    /// unlike the master's, it needs neither why the connection ended nor when.
    pub fn end_session(&mut self) {
        self.reset_session();
        self.ctx.reset_database();
        self.online = false;
    }

    /// Drop the session, as when its connection is replaced or its driver dropped. The outstation
    /// has nothing to report, so this is [`Self::end_session`]: the two names match the master's,
    /// whose `abandon` differs
    pub fn abandon(&mut self) {
        self.end_session();
    }

    /// Reset what a session uses: the phase, the staged responses, the transport sequence, what
    /// was received and the reply to it, and the session state
    fn reset_session(&mut self) {
        self.phase.reset();
        self.slots.clear();
        self.stack.reset(None);
        self.ctx.state.reset();
        self.span = ConfirmSpan::none();
    }

    /// Run `func` with the database, without telling anyone it changed: the outstation sees the
    /// change at its next `poll`
    pub fn transaction<R, F: FnOnce(&mut Database) -> R>(&mut self, func: F) -> R {
        self.ctx.db.with_database(func)
    }

    /// The confirm the core waits for, if any
    #[cfg(test)]
    pub(super) fn confirm_wait_info(&self) -> Option<ConfirmWaitInfo> {
        self.phase.confirm_wait_info()
    }

    /// Where the staged transmission has got, if one is staged, and the transport sequence number
    /// the next frame it formats takes
    #[cfg(test)]
    pub(super) fn formatting(&self) -> (Option<Transmission>, u8) {
        (self.phase.transmission(), self.stack.next_seq())
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> Outstation<A, D> {
    /// Drive the outstation at `now`: see the [module documentation](crate::driver) for what a
    /// driver does with what it returns. It always transmits or waits.
    pub fn poll(&mut self, now: Now) -> Output<'_, Self> {
        <Self as Core>::poll(self, now)
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> Core for Outstation<A, D> {
    /// every poll transmits or waits
    type Boundary = Infallible;

    fn stack(&self) -> &Stack {
        &self.stack
    }

    fn parts(&mut self) -> (&mut Stack, &Span) {
        (&mut self.stack, &self.span.span)
    }

    fn online(&self) -> bool {
        self.online
    }

    /// After the last bytes of a transmission, commit it, which arms the timers that start when a
    /// response is sent
    fn frame_written(&mut self, now: Now) -> bool {
        let Self {
            phase, ctx, span, ..
        } = self;
        span.span.in_scope(|| phase.written(ctx, now.monotonic))
    }

    /// Drive timers and outbound staging at `now`, returning either an [`Output::Transmit`] token
    /// with the next bytes to write or an [`Output::Wait`] token for the read arm, with the next
    /// timer deadline. The read arm runs until it has input, the deadline passes, or something
    /// else needs the core, such as a database update. It never returns [`Output::Repoll`].
    ///
    /// A link-layer reply goes on the wire before anything else: while one waits, a staged
    /// transmission offers it first and isn't formatted until it's written, so nothing the
    /// transmission logs or numbers comes before the reply. A transmission that has started
    /// offers its next bytes, or the same bytes again if they weren't written, before anything
    /// else.
    ///
    /// The timers it processes log in the span of the confirm the core awaited when it was called,
    /// if any. The tokens it returns log in the span of the confirm it awaits once they're
    /// processed. The core keeps that span, and brings it in step with the awaited confirm at each
    /// poll: a wait that a write begins or that input ends changes it at the next poll, so a
    /// confirm wait has one span, from the first poll during the wait to the first poll after it.
    ///
    /// Between sessions, it waits with no deadline, and its read arm discards what is read.
    fn poll(&mut self, now: Now) -> Output<'_, Self> {
        if !self.online {
            return Output::wait(self, None);
        }
        self.ctx.enter(now.monotonic);
        self.span.update(self.phase.confirm_wait_info());
        let outcome = self.span.span.in_scope(|| {
            self.phase
                .poll(&mut self.slots, &mut self.stack, &mut self.ctx)
        });
        self.span.update(self.phase.confirm_wait_info());
        match outcome {
            PollOutcome::Wait(deadline) => Output::wait(self, deadline),
            PollOutcome::Transmit(offer) => Output::transmit(self, offer),
        }
    }
}

/// The span of the confirm the core awaits, if any, which what the core does for it logs in. It's
/// rebuilt at a poll that finds the awaited confirm changed, so a wait has one span however often
/// the core is polled
struct ConfirmSpan {
    awaited: Option<ConfirmWaitInfo>,
    span: Span,
}

impl ConfirmSpan {
    /// No confirm awaited
    fn none() -> Self {
        Self {
            awaited: None,
            span: Span::none(),
        }
    }

    /// The core awaits `awaited`, if anything
    fn update(&mut self, awaited: Option<ConfirmWaitInfo>) {
        if awaited == self.awaited {
            return;
        }
        self.awaited = awaited;
        self.span = match awaited {
            Some(ConfirmWaitInfo::Solicited(ecsn)) => {
                tracing::info_span!("SolConfirmWait", "ecsn" = ecsn.value())
            }
            Some(ConfirmWaitInfo::Unsolicited(seq)) => {
                tracing::info_span!("UnsolConfirmWait", "seq" = seq.value())
            }
            None => Span::none(),
        };
    }
}

impl<'a, A: OutstationApplication, D: DatabaseAccess> Input<'a, Outstation<A, D>> {
    /// Process the input that arrived at `now`, staging any response to be returned by the next
    /// [`Outstation::poll`], in the span of the confirm the core awaits, if any. Input comes
    /// only out of the read arm, which `poll` offers only once nothing is staged.
    ///
    /// The input is taken when the future is first polled, so dropping the future before then
    /// leaves it ready. Dropping it mid-await leaves the phase in flight, so the next `poll`
    /// recovers, as [`Outstation`] describes.
    ///
    /// The core takes `now` when this is called, not when the future is first polled. It's not an
    /// `async fn`, which would keep `now` in its future for as long as it runs.
    pub fn handle(self, now: Now) -> impl Future<Output = ()> + 'a {
        let Outstation {
            phase,
            slots,
            stack,
            ctx,
            span,
            ..
        } = self.into_core();
        ctx.enter(now.monotonic);
        let level = stack.level().application;
        phase.input(slots, ctx, stack.receiver(), level, span.span.clone())
    }
}
