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
use crate::decode::AppDecodeLevel;
use crate::link::EndpointAddress;
use crate::outstation::config::OutstationConfig;
#[cfg(test)]
use crate::outstation::database::Database;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::OutstationApplication;
use crate::phys::PhysAddr;
use crate::transport::{Outbound, TransportData};
use crate::util::clock::{MonotonicTime, Now};

/// Sans-I/O DNP3 outstation application-layer protocol state machine.
///
/// It has no clock: the driver passes the time into each call.
pub(super) struct OutstationCore<A: OutstationApplication, D: DatabaseAccess> {
    phase: Phase,
    slots: Slots,
    ctx: SessionContext<A, D>,
}

impl<A: OutstationApplication, D: DatabaseAccess> OutstationCore<A, D> {
    /// A core over the database `db` lends, whose timers start at `now`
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
        Self {
            phase: Phase::idle(),
            slots: Slots::new(config),
            ctx: SessionContext::new(config, db, max_read_selection, application, now),
        }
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

    /// Reset per-connection protocol state and database selection between communication sessions.
    pub(super) fn reset(&mut self) {
        self.phase.reset();
        self.slots.clear();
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

    /// Drive timers and outbound staging at `now`, returning either a [`Transmit`] borrow token to
    /// write or the next timer deadline to wait on.
    pub(super) fn poll(&mut self, now: Now) -> Output<'_, A, D> {
        self.ctx.enter(now.monotonic);
        match self.phase.poll(&mut self.slots, &mut self.ctx) {
            PollOutcome::Wait(deadline) => Output::Wait(deadline),
            PollOutcome::Transmit(outbound) => Output::Transmit(Transmit {
                outbound,
                phase: &mut self.phase,
                ctx: &mut self.ctx,
            }),
        }
    }

    /// Process one incoming fragment or link-layer message that arrived at `now`, staging any
    /// response to be returned by the next [`Self::poll`].
    ///
    /// Dropping this future mid-await leaves the phase in flight so the next `poll` or
    /// `handle_input` resets per-connection state and the database.
    ///
    /// The core takes `now` when this is called, not when the future is first polled. It's not an
    /// `async fn`, which would keep `now` in its future for as long as it runs.
    pub(super) fn handle_input<'a>(
        &'a mut self,
        input: TransportData<'a>,
        app_decode_level: AppDecodeLevel,
        now: Now,
    ) -> impl Future<Output = ()> + 'a {
        self.ctx.enter(now.monotonic);
        self.phase
            .input(&mut self.slots, &mut self.ctx, input, app_decode_level)
    }
}

/// Output of [`OutstationCore::poll`].
#[must_use]
pub(super) enum Output<'a, A: OutstationApplication, D: DatabaseAccess> {
    /// Transmit this payload, then call [`Transmit::sent`] once the write completes.
    Transmit(Transmit<'a, A, D>),
    /// Nothing to transmit now; wait for incoming input, database updates, or the next timer
    /// deadline.
    Wait(Option<MonotonicTime>),
}

/// Borrow token representing an outbound transmission in progress.
///
/// Holding `Transmit` borrows the [`OutstationCore`], statically preventing `handle_input` or
/// another `poll` while a write is underway. Call [`Self::sent`] once the write completes, or
/// tear down the session with [`OutstationCore::reset`] if the write fails or is cancelled.
/// Dropping `Transmit` without calling [`Self::sent`] leaves the transmission staged, so the next
/// `poll` offers it again.
#[must_use]
pub(super) struct Transmit<'a, A: OutstationApplication, D: DatabaseAccess> {
    outbound: Outbound<'a>,
    phase: &'a mut Phase,
    ctx: &'a mut SessionContext<A, D>,
}

impl<'a, A: OutstationApplication, D: DatabaseAccess> Transmit<'a, A, D> {
    /// The payload to write to the transport.
    pub(super) fn outbound(&self) -> Outbound<'a> {
        self.outbound
    }

    /// Commit the state transition once the write completes at `now`, which arms the timers that
    /// start when a response is sent.
    pub(super) fn sent(self, now: Now) {
        self.ctx.enter(now.monotonic);
        self.phase.sent(self.ctx);
    }
}
