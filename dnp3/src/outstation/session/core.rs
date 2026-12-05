// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;

use tracing::Span;

use super::context::SessionContext;
use super::phase::{Phase, PollOutcome};
use super::response::Slots;
#[cfg(test)]
use super::state::ConfirmWaitInfo;
use crate::decode::CoreDecodeLevel;
use crate::link::{EndpointAddress, LinkRole};
use crate::outstation::config::OutstationConfig;
#[cfg(test)]
use crate::outstation::database::Database;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::OutstationApplication;
use crate::phys::PhysAddr;
use crate::transport::real::reader::{self, Offer, ReadInput, ReceiveConfig, Stack, TransmitToken};
use crate::transport::real::writer::Chunk;
#[cfg(test)]
use crate::transport::real::writer::Transmission;
use crate::util::clock::{MonotonicTime, Now};

/// Sans-I/O DNP3 outstation: the application-layer protocol state machine, with its transport and
/// link layers.
///
/// It has no clock: the driver passes the time into each call.
pub(super) struct OutstationCore<A: OutstationApplication, D: DatabaseAccess> {
    phase: Phase,
    slots: Slots,
    stack: Stack,
    ctx: SessionContext<A, D>,
}

impl<A: OutstationApplication, D: DatabaseAccess> OutstationCore<A, D> {
    /// A core over the database `db` lends, receiving as `receive` says, whose timers start at
    /// `now`, logging nothing until [`Self::set_decode_level`]
    ///
    /// Unsolicited responses and link status requests go to the configured master at `remote`,
    /// such as the remote of a UDP socket, or [`PhysAddr::NONE`] on a connection with one peer.
    ///
    /// `max_read_selection` is the database's, which a deferred READ also holds. The caller reads
    /// it while it still owns the database, so constructing the core never takes its lock.
    pub(super) fn new(
        config: &OutstationConfig,
        receive: ReceiveConfig,
        remote: PhysAddr,
        db: D,
        max_read_selection: u16,
        application: A,
        now: MonotonicTime,
    ) -> Self {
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
        }
    }

    /// Log what is sent and received at `level` from now on
    pub(super) fn set_decode_level(&mut self, level: CoreDecodeLevel) {
        self.stack.set_level(level);
    }

    /// Start a communication session with `master`, the link address it accepts requests from
    /// (unless it responds to any master) and sends unsolicited responses and link status requests
    /// to.
    ///
    /// It drops any transmission staged in an earlier session, even one whose bytes weren't all
    /// written, and anything received in one, so none continues to another master. It doesn't
    /// touch the database: the reset when a session ends re-arms it, and taking its lock here
    /// would make a session start wait behind an application's transaction.
    pub(super) fn begin_session(&mut self, master: EndpointAddress) {
        self.reset_session();
        self.ctx.destination.link = master;
    }

    /// The outstation's own link address
    pub(super) fn outstation_address(&self) -> EndpointAddress {
        self.ctx.config.outstation_address
    }

    /// Reset per-connection protocol state, what was received and the reply to it, the transport
    /// sequence and database selection between communication sessions.
    pub(super) fn reset(&mut self) {
        self.reset_session();
        self.ctx.reset_database();
    }

    /// Reset what a session uses: the phase, the staged responses, the transport sequence, what
    /// was received and the reply to it, and the session state
    fn reset_session(&mut self) {
        self.phase.reset();
        self.slots.clear();
        self.stack.reset();
        self.ctx.state.reset();
    }

    /// Run `func` with the database, without telling anyone it changed: the core sees the change
    /// at its next `poll`
    #[cfg(test)]
    pub(super) fn transaction<R, F: FnOnce(&mut Database) -> R>(&mut self, func: F) -> R {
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

    /// Drive timers and outbound staging at `now`, returning either a [`Transmit`] token with the
    /// next bytes to write or a [`Wait`] token for the read arm, with the next timer deadline.
    ///
    /// A link-layer reply goes on the wire before anything else: while one waits, a staged
    /// transmission offers it first and isn't formatted until it's written, so nothing the
    /// transmission logs or numbers comes before the reply. A transmission that has started
    /// offers its next bytes, or the same bytes again if they weren't written, before anything
    /// else.
    ///
    /// The timers it processes log in the span of the confirm the core awaited when it was called,
    /// if any. The tokens it returns log in the span of the confirm it awaits once they're
    /// processed, so a poll creates a span for them only if a timer ended or replaced that confirm.
    pub(super) fn poll(&mut self, now: Now) -> Output<'_, A, D> {
        self.ctx.enter(now.monotonic);
        let awaited = self.phase.confirm_wait_info();
        let span = self.phase.span();
        let level = self.stack.level();
        let outcome = span.in_scope(|| {
            self.phase.poll(
                &mut self.slots,
                self.stack.formatter(),
                level,
                &mut self.ctx,
            )
        });
        let span = if self.phase.confirm_wait_info() == awaited {
            span
        } else {
            self.phase.span()
        };
        let offer = match outcome {
            PollOutcome::Wait(deadline) => {
                return Output::Wait {
                    read: Wait::new(Input { core: self, span }),
                    deadline,
                }
            }
            PollOutcome::Held(reply) => Offer::Reply(reply),
            PollOutcome::Transmit { len, destination } => Offer::Frame { len, destination },
        };
        Output::Transmit(Transmit {
            core: self,
            offer,
            span,
        })
    }
}

/// Output of [`OutstationCore::poll`].
#[must_use]
pub(super) enum Output<'a, A: OutstationApplication, D: DatabaseAccess> {
    /// Write these bytes, then call [`Transmit::written`] once the write completes.
    Transmit(Transmit<'a, A, D>),
    /// Nothing to transmit now: run the read arm, until it has input, the deadline passes, or
    /// something else needs the core, such as a database update.
    Wait {
        read: Wait<'a, A, D>,
        deadline: Option<MonotonicTime>,
    },
}

/// Borrow token for the next bytes of a transmission to write.
///
/// Holding `Transmit` borrows the [`OutstationCore`], statically preventing input or another
/// `poll` while a write is underway. Call [`Self::written`] once the write completes, or tear down
/// the session with [`OutstationCore::reset`] if the write fails. Dropping `Transmit` without
/// calling [`Self::written`] changes nothing, so the next `poll` offers the same bytes again.
#[must_use]
pub(super) struct Transmit<'a, A: OutstationApplication, D: DatabaseAccess> {
    core: &'a mut OutstationCore<A, D>,
    offer: Offer,
    span: Span,
}

impl<'a, A: OutstationApplication, D: DatabaseAccess> Transmit<'a, A, D> {
    /// The next bytes to write, and where to: the same on every call until [`Self::written`]
    pub(super) fn bytes(&self) -> Chunk<'_> {
        self.core.stack.bytes(&self.offer)
    }

    /// All of the bytes were written at `now`. After the last bytes of a transmission, commit it,
    /// which arms the timers that start when a response is sent.
    ///
    /// Returns the core while the transmission has bytes left, so the caller can poll it for the
    /// next: after a link-layer reply, the transmission it went ahead of.
    pub(super) fn written(self, now: Now) -> Option<&'a mut OutstationCore<A, D>> {
        let OutstationCore {
            phase, stack, ctx, ..
        } = &mut *self.core;
        match self.offer {
            Offer::Reply(_) => {
                stack.reply_written();
                Some(self.core)
            }
            Offer::Frame { .. } => self
                .span
                .in_scope(|| phase.written(ctx, now.monotonic))
                .then_some(self.core),
        }
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> TransmitToken for Transmit<'_, A, D> {
    fn bytes(&self) -> Chunk<'_> {
        Transmit::bytes(self)
    }

    fn next(self, now: Now) -> Option<Self> {
        match self.written(now)?.poll(now) {
            Output::Transmit(next) => Some(next),
            Output::Wait { .. } => None,
        }
    }
}

/// Borrow token for the read arm, which the driver steps until it has input for the core
pub(super) type Wait<'a, A, D> = reader::Wait<Input<'a, A, D>>;

/// What [`Wait::step`] says the read arm does next
#[cfg(test)]
pub(super) type ReadStep<'a, A, D> = reader::ReadStep<Input<'a, A, D>>;

/// Borrow token for a fragment or link-layer message that is ready for the core, which the read
/// arm's tokens wrap until it's ready, with the span of the confirm the core awaits, if any, which
/// what the read arm and the input log goes in
#[must_use]
pub(super) struct Input<'a, A: OutstationApplication, D: DatabaseAccess> {
    core: &'a mut OutstationCore<A, D>,
    span: Span,
}

impl<A: OutstationApplication, D: DatabaseAccess> ReadInput for Input<'_, A, D> {
    fn stack(&self) -> &Stack {
        &self.core.stack
    }

    fn parts(&mut self) -> (&mut Stack, &Span) {
        (&mut self.core.stack, &self.span)
    }

    fn online(&self) -> bool {
        true
    }
}

impl<'a, A: OutstationApplication, D: DatabaseAccess> Input<'a, A, D> {
    /// Process the input that arrived at `now`, staging any response to be returned by the next
    /// [`OutstationCore::poll`]. Input comes only out of the read arm, which `poll` offers only
    /// once nothing is staged.
    ///
    /// The input is taken when the future is first polled, so dropping the future before then
    /// leaves it ready. Dropping it mid-await leaves the phase in flight, so the next `poll`
    /// resets per-connection state and the database.
    ///
    /// The core takes `now` when this is called, not when the future is first polled. It's not an
    /// `async fn`, which would keep `now` in its future for as long as it runs.
    pub(super) fn handle(self, now: Now) -> impl Future<Output = ()> + 'a {
        let Self { core, span } = self;
        let OutstationCore {
            phase,
            slots,
            stack,
            ctx,
        } = core;
        ctx.enter(now.monotonic);
        let level = stack.level().application;
        phase.input(slots, ctx, stack.receiver(), level, span)
    }
}
