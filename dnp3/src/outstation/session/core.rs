// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::num::NonZeroU16;

use super::context::SessionContext;
use super::phase::{Phase, PollOutcome};
use super::response::Slots;
use super::state::ConfirmWaitInfo;
use crate::decode::CoreDecodeLevel;
use crate::link::{EndpointAddress, LinkRole};
use crate::outstation::config::OutstationConfig;
#[cfg(test)]
use crate::outstation::database::Database;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::OutstationApplication;
use crate::phys::PhysAddr;
use crate::transport::real::writer::{Chunk, FrameFormatter};
use crate::transport::TransportData;
use crate::util::clock::{MonotonicTime, Now};

/// Sans-I/O DNP3 outstation application-layer protocol state machine, with the transmit side of
/// its transport and link layers.
///
/// It has no clock: the driver passes the time into each call.
pub(super) struct OutstationCore<A: OutstationApplication, D: DatabaseAccess> {
    phase: Phase,
    slots: Slots,
    formatter: FrameFormatter,
    level: CoreDecodeLevel,
    ctx: SessionContext<A, D>,
}

impl<A: OutstationApplication, D: DatabaseAccess> OutstationCore<A, D> {
    /// A core over the database `db` lends, whose timers start at `now`, logging nothing until
    /// [`Self::set_decode_level`]
    ///
    /// Unsolicited responses and link status requests go to the configured master at `remote`,
    /// such as the remote of a UDP socket, or [`PhysAddr::NONE`] on a connection with one peer.
    ///
    /// `max_read_selection` is the database's, which a deferred READ also holds. The caller reads
    /// it while it still owns the database, so constructing the core never takes its lock.
    pub(super) fn new(
        config: &OutstationConfig,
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
            formatter: FrameFormatter::new(role, config.outstation_address),
            level: CoreDecodeLevel::default(),
            ctx: SessionContext::new(config, remote, db, max_read_selection, application, now),
        }
    }

    /// Log what is sent and received at `level` from now on
    pub(super) fn set_decode_level(&mut self, level: CoreDecodeLevel) {
        self.level = level;
    }

    /// Start a communication session with `master`, the link address it accepts requests from
    /// (unless it responds to any master) and sends unsolicited responses and link status requests
    /// to.
    ///
    /// It drops any transmission staged in an earlier session, even one whose bytes weren't all
    /// written, so none continues to another master. It doesn't touch the database: the reset when
    /// a session ends re-arms it, and taking its lock here would make a session start wait behind
    /// an application's transaction.
    pub(super) fn begin_session(&mut self, master: EndpointAddress) {
        self.reset_session();
        self.ctx.destination.link = master;
    }

    /// The outstation's own link address
    pub(super) fn outstation_address(&self) -> EndpointAddress {
        self.ctx.config.outstation_address
    }

    /// Reset per-connection protocol state, the transport sequence and database selection between
    /// communication sessions.
    pub(super) fn reset(&mut self) {
        self.reset_session();
        self.ctx.reset_database();
    }

    /// Reset what a session's transmissions need: the phase, the staged responses, the transport
    /// sequence and the session state
    fn reset_session(&mut self) {
        self.phase.reset();
        self.slots.clear();
        self.formatter.reset();
        self.ctx.state.reset();
    }

    /// Run `func` with the database, without telling anyone it changed: the core sees the change
    /// at its next `poll`
    #[cfg(test)]
    pub(super) fn transaction<R, F: FnOnce(&mut Database) -> R>(&mut self, func: F) -> R {
        self.ctx.db.with_database(func)
    }

    /// Active confirm-wait tracing span metadata, if the core is waiting for a confirm.
    pub(super) fn confirm_wait_info(&self) -> Option<ConfirmWaitInfo> {
        self.phase.confirm_wait_info()
    }

    /// Drive timers and outbound staging at `now`, returning either a [`Transmit`] token with the
    /// next bytes to write or the next timer deadline to wait on.
    ///
    /// A transmission that has started offers its next bytes, or the same bytes again if they
    /// weren't written, before anything else.
    pub(super) fn poll(&mut self, now: Now) -> Output<'_, A, D> {
        self.ctx.enter(now.monotonic);
        match self.phase.poll(
            &mut self.slots,
            &mut self.formatter,
            self.level,
            &mut self.ctx,
        ) {
            PollOutcome::Wait(deadline) => Output::Wait(deadline),
            PollOutcome::Transmit { len, destination } => Output::Transmit(Transmit {
                core: self,
                len,
                destination,
            }),
        }
    }

    /// Process one incoming fragment or link-layer message that arrived at `now`, staging any
    /// response to be returned by the next [`Self::poll`]. An input the core processes drops a
    /// transmission that is staged, even one whose bytes weren't all written; an input it ignores,
    /// such as a link-layer message, leaves it to continue where it got.
    ///
    /// Dropping this future mid-await leaves the phase in flight so the next `poll` or
    /// `handle_input` resets per-connection state and the database.
    ///
    /// The core takes `now` when this is called, not when the future is first polled. It's not an
    /// `async fn`, which would keep `now` in its future for as long as it runs.
    pub(super) fn handle_input<'a>(
        &'a mut self,
        input: TransportData<'a>,
        now: Now,
    ) -> impl Future<Output = ()> + 'a {
        self.ctx.enter(now.monotonic);
        self.phase.input(
            &mut self.slots,
            &mut self.ctx,
            input,
            self.level.application,
        )
    }
}

/// Output of [`OutstationCore::poll`].
#[must_use]
pub(super) enum Output<'a, A: OutstationApplication, D: DatabaseAccess> {
    /// Write these bytes, then call [`Transmit::written`] once the write completes.
    Transmit(Transmit<'a, A, D>),
    /// Nothing to transmit now; wait for incoming input, database updates, or the next timer
    /// deadline.
    Wait(Option<MonotonicTime>),
}

/// Borrow token for the next bytes of a transmission to write.
///
/// Holding `Transmit` borrows the [`OutstationCore`], statically preventing `handle_input` or
/// another `poll` while a write is underway. Call [`Self::written`] once the write completes, or
/// tear down the session with [`OutstationCore::reset`] if the write fails. Dropping `Transmit`
/// without calling [`Self::written`] changes nothing, so the next `poll` offers the same bytes
/// again.
#[must_use]
pub(super) struct Transmit<'a, A: OutstationApplication, D: DatabaseAccess> {
    core: &'a mut OutstationCore<A, D>,
    /// how many bytes the formatter holds ready
    len: NonZeroU16,
    destination: PhysAddr,
}

impl<'a, A: OutstationApplication, D: DatabaseAccess> Transmit<'a, A, D> {
    /// The next bytes to write, and where to: the same on every call until [`Self::written`]
    pub(super) fn bytes(&self) -> Chunk<'_> {
        Chunk {
            bytes: self.core.formatter.bytes(self.len),
            destination: self.destination,
        }
    }

    /// All of the bytes were written at `now`. After the last bytes of a transmission, commit it,
    /// which arms the timers that start when a response is sent.
    ///
    /// Returns the core while the transmission has bytes left, so the caller can poll it for the
    /// next.
    pub(super) fn written(self, now: Now) -> Option<&'a mut OutstationCore<A, D>> {
        let OutstationCore { phase, ctx, .. } = &mut *self.core;
        phase.written(ctx, now.monotonic).then_some(self.core)
    }
}
