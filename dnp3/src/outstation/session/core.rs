// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;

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
use crate::transport::real::writer::{Chunk, FrameWriter};
use crate::transport::TransportData;
use crate::util::clock::{MonotonicTime, Now};

/// Sans-I/O DNP3 outstation application-layer protocol state machine, with the transmit side of
/// its transport and link layers.
///
/// It has no clock: the driver passes the time into each call.
pub(super) struct OutstationCore<A: OutstationApplication, D: DatabaseAccess> {
    phase: Phase,
    slots: Slots,
    tx: FrameWriter,
    level: CoreDecodeLevel,
    ctx: SessionContext<A, D>,
}

impl<A: OutstationApplication, D: DatabaseAccess> OutstationCore<A, D> {
    /// A core over the database `db` lends, whose timers start at `now`, logging nothing until
    /// [`Self::set_decode_level`]
    ///
    /// `max_read_selection` is the database's, which a deferred READ also holds. The caller reads
    /// it while it still owns the database, so constructing the core never takes its lock.
    pub(super) fn new(
        config: &OutstationConfig,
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
            tx: FrameWriter::new(role, config.outstation_address),
            level: CoreDecodeLevel::default(),
            ctx: SessionContext::new(config, db, max_read_selection, application, now),
        }
    }

    /// Log what is sent and received at `level` from now on
    pub(super) fn set_decode_level(&mut self, level: CoreDecodeLevel) {
        self.level = level;
    }

    pub(super) fn change_master_address(&mut self, address: EndpointAddress) {
        self.ctx.destination.link = address;
    }

    /// Where unsolicited responses and link status requests go, such as the remote of a UDP socket
    pub(super) fn set_destination(&mut self, phys: PhysAddr) {
        self.ctx.destination.phys = phys;
    }

    /// The outstation's own link address
    pub(super) fn outstation_address(&self) -> EndpointAddress {
        self.ctx.config.outstation_address
    }

    /// Reset per-connection protocol state, the transport sequence and database selection between
    /// communication sessions.
    pub(super) fn reset(&mut self) {
        self.phase.reset();
        self.slots.clear();
        self.tx.reset();
        self.ctx.reset();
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
    /// next frame to write or the next timer deadline to wait on.
    ///
    /// A transmission that has started offers its next frame, or the same frame again if it
    /// wasn't written, before anything else.
    pub(super) fn poll(&mut self, now: Now) -> Output<'_, A, D> {
        self.ctx.enter(now.monotonic);
        match self
            .phase
            .poll(&mut self.slots, &mut self.tx, self.level, &mut self.ctx)
        {
            PollOutcome::Wait(deadline) => Output::Wait(deadline),
            PollOutcome::Transmit => Output::Transmit(Transmit { core: self }),
        }
    }

    /// Process one incoming fragment or link-layer message that arrived at `now`, staging any
    /// response to be returned by the next [`Self::poll`]. A transmission whose frames weren't
    /// all written is dropped.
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
        self.tx.abandon();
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
    /// Write this frame, then call [`Transmit::written`] once the write completes.
    Transmit(Transmit<'a, A, D>),
    /// Nothing to transmit now; wait for incoming input, database updates, or the next timer
    /// deadline.
    Wait(Option<MonotonicTime>),
}

/// Borrow token for one frame to write.
///
/// Holding `Transmit` borrows the [`OutstationCore`], statically preventing `handle_input` or
/// another `poll` while a write is underway. Call [`Self::written`] once the write completes, or
/// tear down the session with [`OutstationCore::reset`] if the write fails. Dropping `Transmit`
/// without calling [`Self::written`] changes nothing, so the next `poll` offers the same frame
/// again.
#[must_use]
pub(super) struct Transmit<'a, A: OutstationApplication, D: DatabaseAccess> {
    core: &'a mut OutstationCore<A, D>,
}

impl<'a, A: OutstationApplication, D: DatabaseAccess> Transmit<'a, A, D> {
    /// The frame to write, and where to: the same on every call until [`Self::written`]
    pub(super) fn frame(&self) -> Chunk<'_> {
        self.core.tx.frame()
    }

    /// The whole frame was written at `now`. After the last frame of a transmission, commit it,
    /// which arms the timers that start when a response is sent.
    ///
    /// Returns the core while the transmission has frames left, so the caller can poll it for the
    /// next one.
    pub(super) fn written(self, now: Now) -> Option<&'a mut OutstationCore<A, D>> {
        let OutstationCore { phase, tx, ctx, .. } = &mut *self.core;
        if !tx.written() {
            return Some(self.core);
        }
        ctx.enter(now.monotonic);
        phase.sent(ctx);
        None
    }
}
