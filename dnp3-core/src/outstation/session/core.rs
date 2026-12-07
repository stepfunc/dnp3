// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::future::Future;
use core::mem::DropGuard;

use tracing::Span;

use super::context::SessionContext;
use super::phase::Phase;
use super::response::Slots;
use super::state::ConfirmWaitInfo;
use crate::decode::DecodeLevel;
use crate::driver::token::{Core, Input, Output, Role};
use crate::link::{EndpointAddress, LinkRole};
use crate::outstation::config::{OutstationConfig, OutstationTransport};
use crate::outstation::database::{Database, DatabaseAccess, PreparedDatabase};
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
/// database, but doesn't reset the stack: input it already received survives, and the receive
/// side yields it next. I/O code that wants that input gone drops the session.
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
    /// Constructing it never takes the database's access: the limit on the headers a READ selects,
    /// which a deferred READ also holds, was read when the database was prepared.
    pub fn new(
        config: &OutstationConfig,
        transport: OutstationTransport,
        database: PreparedDatabase<D>,
        application: A,
        now: MonotonicTime,
    ) -> Self {
        let (db, max_read_selection) = database.into_parts();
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
            ctx: SessionContext::new(config, remote, db, max_read_selection, application, now),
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
        Session {
            guard: DropGuard::new(self, Self::end_session),
        }
    }

    /// End the session of a dropped [`Session`]: forget its protocol state, the transmission it
    /// staged, even one whose bytes weren't all written, what was received and the reply to it,
    /// and the transport sequence, and re-arm the database, so events sent but not confirmed are
    /// sent again in the next session
    fn end_session(&mut self) {
        self.phase.reset();
        self.slots.clear();
        self.stack.reset(None);
        self.ctx.reset();
        self.span = ConfirmSpan::none();
    }

    /// The confirm the core waits for, if any
    #[cfg(test)]
    fn confirm_wait_info(&self) -> Option<ConfirmWaitInfo> {
        self.phase.confirm_wait_info()
    }

    /// Where the staged transmission has got, if one is staged, and the transport sequence number
    /// the next frame it formats takes
    #[cfg(test)]
    fn formatting(&self) -> (Option<Transmission>, u8) {
        (self.phase.transmission(), self.stack.next_seq())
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
/// the outstation forgets the session's protocol state, the transmission it staged, even one whose
/// bytes weren't all written, what was received and the reply to it, and the transport sequence,
/// and re-arms the database, so events sent but not confirmed are sent again in the next session.
/// The outstation has nothing to report when a session ends, so unlike the master's, its session
/// takes no reason.
#[must_use = "dropping a session ends it"]
pub struct Session<'a, A: OutstationApplication, D: DatabaseAccess> {
    guard: Guard<'a, A, D>,
}

/// The outstation a [`Session`] holds, which ends the session when it's dropped
type Guard<'a, A, D> = DropGuard<&'a mut Outstation<A, D>, fn(&mut Outstation<A, D>)>;

impl<A: OutstationApplication, D: DatabaseAccess> Session<'_, A, D> {
    /// Run the outstation's pending work at `now` and return what to do next: write or wait. See
    /// the [module documentation](crate::driver) for what your I/O code does with each. It always
    /// transmits or waits.
    pub fn poll(&mut self, now: Now) -> Output<'_, Outstation<A, D>> {
        <Outstation<A, D> as Core>::poll(&mut self.guard, now)
    }

    /// Manage the outstation's database and decode level during the session
    pub fn manage(&mut self) -> Management<'_, A, D> {
        self.guard.manage()
    }
}

/// What tests look at inside the outstation a session runs
#[cfg(test)]
impl<A: OutstationApplication, D: DatabaseAccess> Session<'_, A, D> {
    /// The confirm the core waits for, if any
    pub(super) fn confirm_wait_info(&self) -> Option<ConfirmWaitInfo> {
        self.guard.confirm_wait_info()
    }

    /// Where the staged transmission has got, if one is staged, and the transport sequence number
    /// the next frame it formats takes
    pub(super) fn formatting(&self) -> (Option<Transmission>, u8) {
        self.guard.formatting()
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

impl<A: OutstationApplication, D: DatabaseAccess> Core for Outstation<A, D> {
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

    /// Run timers and staged output at `now`, returning either an [`Output::Transmit`] token
    /// with the next bytes to write or an [`Output::Wait`] with the receive token and the next
    /// timer deadline. The receive side runs until it has input, the deadline passes, or something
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
    fn poll(&mut self, now: Now) -> Output<'_, Self> {
        self.ctx.enter(now.monotonic);
        self.span.update(self.phase.confirm_wait_info());
        let outcome = self.span.span.in_scope(|| {
            self.phase
                .poll(&mut self.slots, &mut self.stack, &mut self.ctx)
        });
        self.span.update(self.phase.confirm_wait_info());
        Output::new(self, outcome)
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> Role for Outstation<A, D> {
    /// every poll transmits or waits
    type Boundary = !;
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
    /// [`Session::poll`], in the span of the confirm the core awaits, if any. Input comes
    /// only out of the receive side, which `poll` offers only during a session, once nothing is
    /// staged.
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
