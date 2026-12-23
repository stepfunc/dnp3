// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::future::Future;

use super::context::SessionContext;
use super::phase::Phase;
use super::response::Slots;
use super::state::{ConfirmWaitInfo, KeepAlive};
use crate::decode::AppDecodeLevel;
use crate::driver::token::PollOutcome;
use crate::driver::PhysAddr;
use crate::fmt::Span;
use crate::link::EndpointAddress;
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::OutstationApplication;
use crate::transport::reader::Stack;
use crate::transport::Fragment;
use crate::util::clock::MonotonicTime;

/// One outstation of a channel: its phase, response slots, session state, database and
/// application, and the span it logs in
pub(super) struct Station<A: OutstationApplication, D: DatabaseAccess> {
    phase: Phase,
    slots: Slots,
    ctx: SessionContext<A, D>,
    span: StationSpan,
}

impl<A: OutstationApplication, D: DatabaseAccess> Station<A, D> {
    /// The outstation `config` describes, over `database`, sending what it starts to `remote`,
    /// whose timers start at `now`
    pub(super) fn new(
        config: &OutstationConfig,
        remote: PhysAddr,
        database: D,
        application: A,
        now: MonotonicTime,
    ) -> Self {
        Self {
            phase: Phase::idle(),
            slots: Slots::new(config),
            ctx: SessionContext::new(config, remote, database, application, now),
            span: StationSpan::none(),
        }
    }

    /// The station's link address
    pub(super) fn address(&self) -> EndpointAddress {
        self.ctx.config.outstation_address
    }

    /// Begin a session with `master`, or the configured master if `None`, logging in a span of
    /// the station's address created in the caller's span
    pub(super) fn begin_session(&mut self, master: Option<EndpointAddress>) {
        // building the station, and ending a session, leave it reset
        self.ctx.destination.link = master.unwrap_or(self.ctx.config.master_address);
        self.span = StationSpan::begin(self.ctx.config.outstation_address);
    }

    /// Forget the session's last request, a pending select, a recorded time and a held READ, and
    /// the transmission it staged, and re-arm the database
    pub(super) fn end_session(&mut self) {
        self.phase.reset();
        self.slots.clear();
        self.ctx.reset();
        self.span = StationSpan::none();
    }

    /// Take the time of a call
    pub(super) fn enter(&mut self, now: MonotonicTime) {
        self.ctx.enter(now);
    }

    /// Recover a phase that a dropped input left in flight, then have `stack` offer the next frame
    /// of the transmission staged, if any
    pub(super) fn offer_staged(&mut self, stack: &mut Stack) -> Option<PollOutcome> {
        let Self {
            phase,
            slots,
            ctx,
            span,
        } = self;
        span.in_scope(phase, |phase| phase.offer_staged(slots, stack, ctx))
    }

    /// Run the timers and idle work, with the channel's `keep_alive`, and have `stack` offer the
    /// first frame of what that stages, if anything
    pub(super) fn run_timers(
        &mut self,
        stack: &mut Stack,
        keep_alive: &KeepAlive,
    ) -> Option<PollOutcome> {
        let Self {
            phase,
            slots,
            ctx,
            span,
        } = self;
        span.in_scope(phase, |phase| {
            phase.run_timers(slots, stack, ctx, keep_alive)
        })
    }

    /// The next timer deadline, with the channel's `keep_alive`
    pub(super) fn deadline(&self, keep_alive: &KeepAlive) -> Option<MonotonicTime> {
        self.phase.deadline(&self.ctx, keep_alive)
    }

    /// The frame offered was written at `now`. Returns true while the transmission has frames
    /// left; after its last frame, commits it. With nothing staged, does nothing
    pub(super) fn written(&mut self, keep_alive: &mut KeepAlive, now: MonotonicTime) -> bool {
        let Self {
            phase, ctx, span, ..
        } = self;
        span.in_scope(phase, |phase| phase.written(ctx, keep_alive, now))
    }

    /// Process `fragment`, sent to this station or broadcast, in the station's span
    pub(super) fn input<'a>(
        &'a mut self,
        keep_alive: &'a mut KeepAlive,
        fragment: &'a Fragment<'a>,
        level: AppDecodeLevel,
    ) -> impl Future<Output = ()> + 'a {
        let Self {
            phase,
            slots,
            ctx,
            span,
        } = self;
        span.update(phase.confirm_wait_info());
        phase.input(slots, ctx, keep_alive, fragment, level, span)
    }

    /// The station's database
    pub(super) fn database(&mut self) -> &mut D {
        &mut self.ctx.db
    }
}

/// The span a station logs in: the span of its address, created when a session begins, or within
/// it the span of the confirm the station awaits, if any. The confirm's span is rebuilt when the
/// station is found awaiting a different confirm, so a wait has one span however often the
/// station is polled
pub(super) struct StationSpan {
    /// the span of the station's address
    pub(super) address: Span,
    awaited: Option<ConfirmWaitInfo>,
    /// the span of the confirm the station awaits, or the address span if it awaits none
    current: Span,
}

impl StationSpan {
    /// No session
    fn none() -> Self {
        Self {
            address: Span::none(),
            awaited: None,
            current: Span::none(),
        }
    }

    /// The span of a session of the station at `address`, created in the caller's span
    fn begin(address: EndpointAddress) -> Self {
        let address = info_span!("Outstation", "address" = address.raw_value());
        Self {
            current: address.clone(),
            address,
            awaited: None,
        }
    }

    /// Run `func` with `phase` in the span of the confirm it awaits, and bring the span in step
    /// with the confirm it awaits after
    fn in_scope<T, F: FnOnce(&mut Phase) -> T>(&mut self, phase: &mut Phase, func: F) -> T {
        self.update(phase.confirm_wait_info());
        let output = self.current.in_scope(|| func(phase));
        self.update(phase.confirm_wait_info());
        output
    }

    /// The span of the confirm the station awaits, or no span if it awaits none
    pub(super) fn wait(&self) -> Span {
        match self.awaited {
            Some(_) => self.current.clone(),
            None => Span::none(),
        }
    }

    /// The station awaits `awaited`, if anything
    fn update(&mut self, awaited: Option<ConfirmWaitInfo>) {
        if awaited == self.awaited {
            return;
        }
        self.awaited = awaited;
        self.current = self.address.in_scope(|| match awaited {
            Some(ConfirmWaitInfo::Solicited(ecsn)) => {
                info_span!("SolConfirmWait", "ecsn" = ecsn.value())
            }
            Some(ConfirmWaitInfo::Unsolicited(seq)) => {
                info_span!("UnsolConfirmWait", "seq" = seq.value())
            }
            None => self.address.clone(),
        });
    }
}

#[cfg(test)]
mod test_access {
    use super::*;
    use crate::transport::writer::Transmission;

    impl<A: OutstationApplication, D: DatabaseAccess> Station<A, D> {
        /// The confirm the station waits for, if any
        pub(in crate::outstation::session) fn confirm_wait_info(&self) -> Option<ConfirmWaitInfo> {
            self.phase.confirm_wait_info()
        }

        /// Where the staged transmission has got, if one is staged
        pub(crate) fn transmission(&self) -> Option<Transmission> {
            self.phase.transmission()
        }
    }
}
