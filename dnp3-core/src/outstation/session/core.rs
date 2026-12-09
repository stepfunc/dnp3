// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::future::Future;

use super::context::SessionContext;
use super::phase::Phase;
use super::response::Slots;
use super::state::ConfirmWaitInfo;
use crate::decode::DecodeLevel;
use crate::driver::token::{self, Action, Core, CoreOps, Input, PollOutcome};
use crate::fmt::Span;
use crate::link::{EndpointAddress, LinkRole};
use crate::outstation::config::{OutstationConfig, OutstationTransport};
use crate::outstation::database::{Database, DatabaseAccess};
use crate::outstation::traits::OutstationApplication;
use crate::transport::reader::Stack;
#[cfg(test)]
use crate::transport::writer::Transmission;
use crate::util::clock::{MonotonicTime, Now};

/// Sans-I/O DNP3 outstation: the application-layer protocol state machine, with its transport and
/// link layers.
///
/// It has no clock: your I/O code passes the time into each call.
///
/// It communicates in sessions: [`Self::begin_session`], when a connection is up, returns the
/// [`Session`] that runs the outstation until it's dropped, when the connection is gone. Between
/// sessions, and before the first, nothing is sent or read, while [`Self::manage`] still reaches
/// the database and the decode level.
///
/// Dropping the future of [`Input::handle`] while it awaits a callback leaves the core to recover
/// at its next poll, which logs a warning, resets the session's protocol state and re-arms the
/// database, but doesn't reset the stack: input it already received survives, and a later poll
/// hands it over. I/O code that wants that input gone drops the session.
/// The master's core drops its task in progress instead.
pub struct Outstation<A: OutstationApplication, D: DatabaseAccess> {
    phase: Phase,
    slots: Slots,
    stack: Stack,
    ctx: SessionContext<A, D>,
    span: ConfirmSpan,
}

impl<A: OutstationApplication, D: DatabaseAccess> core::fmt::Debug for Outstation<A, D> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Outstation").finish_non_exhaustive()
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> Outstation<A, D> {
    /// An outstation over `database`, reaching its master over `transport`, whose timers start at
    /// `now`, logging nothing until [`Management::set_decode_level`]
    ///
    /// It reads the database once, through `database`, for the limit on the headers a READ
    /// selects, so build it outside any transaction that holds a shared database's access.
    pub fn new(
        config: &OutstationConfig,
        transport: OutstationTransport,
        database: D,
        application: A,
        now: MonotonicTime,
    ) -> Self {
        let (receive, remote) = transport.into_parts();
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
            ctx: SessionContext::new(config, remote, database, application, now),
            span: ConfirmSpan::none(),
        }
    }

    /// Manage the outstation's database and decode level
    pub fn manage(&mut self) -> Management<'_, A, D> {
        Management { outstation: self }
    }

    /// Start a communication session with `master`, or the configured master if `None`, once a
    /// connection is up, returning the session that runs the outstation until it's dropped. The
    /// master is the link address the session accepts requests from (unless the outstation
    /// responds to any master) and sends unsolicited responses and link status requests to.
    ///
    /// The session starts with nothing staged or received and the transport sequence starting
    /// over. It doesn't touch the database: the end of the last session re-armed it, and taking
    /// its lock here would make a session start wait behind an application's transaction.
    pub fn begin_session(&mut self, master: Option<EndpointAddress>) -> Session<'_, A, D> {
        // building the outstation, and ending a session, leave it reset
        self.ctx.destination.link = master.unwrap_or(self.ctx.config.master_address);
        Session { outstation: self }
    }

    /// End the session of a dropped [`Session`]: forget its last request, a pending select and a
    /// deferred read, the transmission it staged, even one whose bytes weren't all written, what
    /// was received and the reply to it, and the transport sequence, and re-arm the database, so
    /// events sent but not confirmed can be sent again in the next session
    fn end_session(&mut self) {
        self.phase.reset();
        self.slots.clear();
        self.stack.reset(None);
        self.ctx.reset();
        self.span = ConfirmSpan::none();
    }
}

/// The outstation's database and decode level, which outlive its sessions
///
/// [`Outstation::manage`] returns one between sessions and [`Session::manage`] during one.
pub struct Management<'a, A: OutstationApplication, D: DatabaseAccess> {
    outstation: &'a mut Outstation<A, D>,
}

impl<A: OutstationApplication, D: DatabaseAccess> Management<'_, A, D> {
    /// Log what is sent and received at `level` from now on
    pub fn set_decode_level(&mut self, level: DecodeLevel) {
        self.outstation.stack.set_level(level);
    }
}

/// The outstation's database, changed without telling anyone: during a session, the outstation
/// sees a change at its next poll
impl<A: OutstationApplication, D: DatabaseAccess> DatabaseAccess for Management<'_, A, D> {
    fn with_database<R>(&mut self, func: impl FnOnce(&mut Database) -> R) -> R {
        self.outstation.ctx.db.with_database(func)
    }
}

/// An outstation's communication session, from [`Outstation::begin_session`] until it's dropped
///
/// It runs the outstation: [`Self::poll`] returns the tokens for its reads and writes, and
/// [`Self::manage`] reaches the database and decode level meanwhile. Dropping it ends the session:
/// the outstation forgets the last request, a pending select and a deferred read, the transmission
/// it staged, even one whose bytes weren't all written, what was received and the reply to it, and
/// the transport sequence. It re-arms the database, so events sent but not confirmed can be sent
/// again in the next session, to a read that asks for them or unsolicited if their class is
/// enabled. It keeps its unsolicited reporting state (the enabled classes, whether its first
/// unsolicited response was confirmed, its sequence), its restart indication and its keep-alive
/// timer.
/// The outstation has nothing to report when a session ends, so unlike the master's, its session
/// takes no reason.
#[must_use = "dropping a session ends it"]
pub struct Session<'a, A: OutstationApplication, D: DatabaseAccess> {
    outstation: &'a mut Outstation<A, D>,
}

impl<A: OutstationApplication, D: DatabaseAccess> Drop for Session<'_, A, D> {
    fn drop(&mut self) {
        self.outstation.end_session();
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> Session<'_, A, D> {
    /// Run the outstation's pending work at `now` and return the one thing to do next: write,
    /// handle input, read, or end the session. See the [module documentation](crate::driver) for
    /// what your I/O code does with each.
    ///
    /// A link-layer reply the outstation owes goes on the wire before anything else: while one
    /// waits, a poll offers it and runs nothing. While it has no transmission staged, the
    /// outstation processes the frames read so far and hands over the input they complete before
    /// any timer runs. It judges that input against the time of the call that processes it: the
    /// core records no arrival time for what was read. A transmission that has started offers its next bytes, or the same
    /// bytes again if they weren't written, before either.
    ///
    /// The timers a poll processes log in the span of the confirm the outstation awaited when it
    /// was called, if any. What it returns logs in the span of the confirm it awaits once that
    /// is processed. The outstation keeps that span, and brings it in step with the awaited
    /// confirm at each poll: a wait that a write begins or that input ends changes it at the next
    /// poll, so a confirm wait has one span, from the first poll during the wait to the first
    /// poll after it.
    pub fn poll(&mut self, now: Now) -> Action<'_, Outstation<A, D>> {
        token::poll(self.outstation, now)
    }

    /// Manage the outstation's database and decode level during the session
    pub fn manage(&mut self) -> Management<'_, A, D> {
        self.outstation.manage()
    }
}

/// What tests look at inside the outstation a session runs
#[cfg(test)]
impl<A: OutstationApplication, D: DatabaseAccess> Session<'_, A, D> {
    /// The confirm the core waits for, if any
    pub(super) fn confirm_wait_info(&self) -> Option<ConfirmWaitInfo> {
        self.outstation.phase.confirm_wait_info()
    }

    /// Where the staged transmission has got, if one is staged, and the transport sequence number
    /// the next frame it formats takes
    pub(super) fn formatting(&self) -> (Option<Transmission>, u8) {
        (
            self.outstation.phase.transmission(),
            self.outstation.stack.next_seq(),
        )
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> core::fmt::Debug for Session<'_, A, D> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> core::fmt::Debug for Management<'_, A, D> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Management").finish_non_exhaustive()
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> CoreOps for Outstation<A, D> {
    fn stack(&self) -> &Stack {
        &self.stack
    }

    fn parts(&mut self) -> (&mut Stack, &Span) {
        (&mut self.stack, &self.span.span)
    }

    /// After the last bytes of a transmission, commit it, which arms the timers that start when a
    /// response is sent
    fn frame_written(&mut self, now: Now) -> bool {
        let Self {
            phase, ctx, span, ..
        } = self;
        span.span.in_scope(|| phase.written(ctx, now.monotonic))
    }

    fn enter(&mut self, now: Now) {
        self.ctx.enter(now.monotonic);
    }

    /// Have the receive side process the frames read so far, or run timers and staged output: the
    /// next bytes to write, or the next timer deadline to wait until.
    fn run(&mut self) -> PollOutcome {
        self.span.update(self.phase.confirm_wait_info());
        let outcome = self.span.span.in_scope(|| {
            self.phase
                .poll(&mut self.slots, &mut self.stack, &mut self.ctx)
        });
        self.span.update(self.phase.confirm_wait_info());
        outcome
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> Core for Outstation<A, D> {}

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
                info_span!("SolConfirmWait", "ecsn" = ecsn.value())
            }
            Some(ConfirmWaitInfo::Unsolicited(seq)) => {
                info_span!("UnsolConfirmWait", "seq" = seq.value())
            }
            None => Span::none(),
        };
    }
}

impl<'a, A: OutstationApplication, D: DatabaseAccess> Input<'a, Outstation<A, D>> {
    /// Process the input that arrived at `now`, staging any response to be returned by the next
    /// [`Session::poll`], in the span of the confirm the core awaits, if any. Input comes
    /// only out of a poll, which hands it over only during a session, once nothing is staged.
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
