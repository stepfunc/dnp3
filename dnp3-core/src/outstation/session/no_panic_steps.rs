// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The functions `Input::handle` calls between the application's callbacks, for the no-panic check
//!
//! The check can't cover `handle` as a whole: every `async fn` checks that it isn't polled again
//! once it's done. So [`Steps::run`] receives a fragment as `handle` does and calls the plain
//! functions that answer it, though not always as a session would: it may answer a request that gets
//! no response, for example. Code written directly in the async functions isn't covered, so logic
//! that deserves the check goes in a function that this calls too.

use core::hint::black_box;

use super::broadcast::action;
use super::context::SessionContext;
use super::control::control_response;
use super::non_read::{freeze_time, get_iin2, handle_restart};
use super::request::resend;
use super::response::Slots;
use super::state::{FragmentType, Intake, KeepAlive, LastValidRequest, Received};
use crate::app::control::CommandStatus;
use crate::app::parse::parser::HeaderCollection;
use crate::app::{
    FunctionCode, Iin, Iin2, Period, RequestHeader, ResponseFunction, ResponseHeader, Sequence,
};
use crate::decode::AppDecodeLevel;
use crate::driver::PhysAddr;
use crate::outstation::config::OutstationConfig;
use crate::outstation::control::select::{PendingSelect, Selection};
use crate::outstation::database::{Database, DatabaseAccess};
use crate::outstation::target::{FreezeTarget, Selector, WriteHeader, WriteTarget};
use crate::outstation::traits::{OutstationApplication, RestartDelay};
use crate::transport::{Fragment, FragmentAddr};
use crate::util::clock::MonotonicTime;

/// What the steps of one outstation work on
pub(crate) struct Steps<A, D> {
    ctx: SessionContext<A, D>,
    slots: Slots,
    keep_alive: KeepAlive,
}

impl<A: OutstationApplication, D: DatabaseAccess> Steps<A, D> {
    pub(crate) fn new(
        config: &OutstationConfig,
        keep_alive: Option<Period>,
        database: D,
        application: A,
        now: MonotonicTime,
    ) -> Self {
        let address = config.session.outstation_address;
        Self {
            ctx: SessionContext::new(config, PhysAddr::NONE, database, application, now),
            slots: Slots::new(config),
            keep_alive: KeepAlive::new(keep_alive, Some(address), now),
        }
    }

    /// Receive `fragment` at `now` and call what answers it
    #[no_panic::no_panic]
    #[inline(never)]
    pub(crate) fn run(&mut self, fragment: Fragment<'_>, now: MonotonicTime) {
        self.ctx.enter(now);
        let level = AppDecodeLevel::Nothing;
        match self.ctx.receive(fragment, &mut self.keep_alive, level) {
            None => {}
            Some(Intake::UnknownFunction(_, seq)) => {
                let transient = &mut self.slots.transient;
                self.ctx.stage_unknown_function(transient, seq);
            }
            Some(Intake::Confirm(from, header)) => self.confirm(from, header),
            Some(Intake::Request(received)) => self.request(received),
        }
    }

    /// Clear what a confirm covers and go on with a READ, or report a confirm nothing awaits
    fn confirm(&mut self, from: FragmentAddr, header: RequestHeader) {
        let Self { ctx, slots, .. } = self;
        ctx.on_unexpected_confirm(header);
        ctx.state.broadcast.confirmed(ResponseFunction::Response);
        ctx.state
            .broadcast
            .confirmed(ResponseFunction::UnsolicitedResponse);
        black_box(ctx.db.with_database(|db| {
            db.clear_written_events(|id| {
                black_box(id);
            })
        }));
        black_box(ctx.next_read_fragment(&mut slots.sol, from, header.control.seq));
        ctx.reset_database();
        black_box(ctx.stage_held_read(&mut slots.sol));
    }

    fn request(&mut self, received: Received<'_>) {
        let Received {
            from,
            header,
            fragment,
        } = received;
        let Self { ctx, slots, .. } = self;
        let (sol, seq) = (&mut slots.sol, header.control.seq);
        match fragment {
            FragmentType::NewRead(hash, objects) | FragmentType::RepeatRead(hash, objects) => {
                ctx.hold_read(hash, seq, from, Ok(objects));
                black_box(ctx.accept_read(sol, from, header, hash, objects));
            }
            FragmentType::MalformedRequest(hash, err) => {
                ctx.hold_read(hash, seq, from, Err(err.into()));
                black_box(ctx.reject(sol, from, header, hash, err.into()));
            }
            FragmentType::Resend => {
                black_box(resend(sol, from));
            }
            FragmentType::Broadcast(objects) => {
                if let Ok(objects) = ctx.admit_broadcast(header, objects) {
                    let iin2 = self.non_read(from, seq, 0, Selection::None, objects.headers());
                    black_box(action(iin2, header.function));
                }
            }
            FragmentType::NewNonRead {
                hash,
                objects,
                selection,
            } => match ctx.admit(objects) {
                Ok(objects) => {
                    self.non_read(from, seq, hash, selection, objects.headers());
                }
                Err(_) => {
                    black_box(ctx.reject(sol, from, header, hash, Iin2::PARAMETER_ERROR));
                }
            },
        }
    }

    /// Run and answer a request other than a READ, returning its IIN2 bits
    fn non_read(
        &mut self,
        from: FragmentAddr,
        seq: Sequence,
        hash: u64,
        selection: Selection,
        objects: HeaderCollection<'_>,
    ) -> Iin2 {
        let iin2 = get_iin2(objects);
        let iin2 = iin2
            | match objects.function() {
                FunctionCode::Write => self.write(objects),
                FunctionCode::Select
                | FunctionCode::Operate
                | FunctionCode::DirectOperate
                | FunctionCode::DirectOperateNoResponse => {
                    self.control(from, seq, hash, selection, objects)
                }
                FunctionCode::RecordCurrentTime => {
                    self.ctx.state.last_recorded_time = Some(self.ctx.now);
                    Iin2::default()
                }
                FunctionCode::EnableUnsolicited | FunctionCode::DisableUnsolicited => {
                    self.ctx.handle_unsolicited_classes(objects)
                }
                FunctionCode::AssignClass => self
                    .ctx
                    .db
                    .with_database(|db| db.assign_classes(&objects))
                    .err()
                    .unwrap_or_default(),
                FunctionCode::ColdRestart
                | FunctionCode::WarmRestart
                | FunctionCode::DelayMeasure => {
                    self.delay(from, seq);
                    Iin2::default()
                }
                _ => freeze(objects),
            };
        let Self { ctx, slots, .. } = self;
        let header = ResponseHeader::solicited(seq, Iin::default() | iin2);
        black_box(ctx.publish_solicited(from, slots.sol.empty(header)));
        ctx.state.last_valid_request = Some(LastValidRequest::new(seq, hash));
        iin2
    }

    fn write(&mut self, objects: HeaderCollection<'_>) -> Iin2 {
        let mut selector = Selector::new(FunctionCode::Write);
        let mut iin2 = Iin2::default();
        for header in objects.iter() {
            let ctx = &mut self.ctx;
            match selector.select::<WriteTarget>(header) {
                Ok(WriteHeader::Attr(attr)) => {
                    let check = |db: &mut Database| db.get_attr_map().can_write(attr).is_ok();
                    black_box(ctx.db.with_database(check));
                }
                Ok(WriteHeader::Iin(bits)) => iin2 |= ctx.handle_write_iin(&mut selector, bits),
                Ok(WriteHeader::DeadBands16(items)) => {
                    black_box(ctx.apply_write_dead_bands(items));
                }
                Ok(WriteHeader::DeadBands32(items)) => {
                    black_box(ctx.apply_write_dead_bands(items));
                }
                Ok(WriteHeader::DeadBandsFloat(items)) => {
                    black_box(ctx.apply_write_dead_bands(items));
                }
                Ok(WriteHeader::AbsoluteTime(seq)) => {
                    black_box(seq.single());
                }
                Ok(WriteHeader::LastRecordedTime(seq)) => {
                    let time = ctx.take_recorded_time(seq);
                    match black_box(time) {
                        Ok(_) => {}
                        Err(refusal) => iin2 |= selector.refuse(refusal),
                    }
                }
                Err(err) => iin2 |= err,
            }
        }
        iin2
    }

    /// Match and echo the controls of a request, without executing them
    fn control(
        &mut self,
        from: FragmentAddr,
        seq: Sequence,
        hash: u64,
        selection: Selection,
        objects: HeaderCollection<'_>,
    ) -> Iin2 {
        let Self { ctx, slots, .. } = self;
        let controls = match ctx.controls(objects) {
            Ok(controls) => controls,
            Err(iin2) => return iin2,
        };
        let timeout = ctx.config.select_timeout;
        let status = selection
            .match_operate(ctx.now, timeout, seq, controls.hash())
            .map_or_else(|status| status, |()| black_box(CommandStatus::Success));
        let (result, staged) = slots.sol.build(|cursor| {
            controls
                .respond_with_status(cursor, status)
                .map(|()| status)
        });
        black_box(ctx.publish_solicited(from, control_response(seq, result, staged)));
        // the next call starts its timeout
        ctx.state.selection = Selection::Pending(PendingSelect::new(seq, hash, controls.hash()));
        Iin2::default()
    }

    /// Answer a restart, or a delay measurement, which is answered as one in milliseconds
    fn delay(&mut self, from: FragmentAddr, seq: Sequence) {
        let delay = match black_box(0u8) {
            0 => None,
            1 => Some(RestartDelay::Seconds(black_box(0))),
            _ => Some(RestartDelay::Milliseconds(black_box(0))),
        };
        let response = handle_restart(&mut self.slots.sol, seq, delay);
        black_box(self.ctx.publish_solicited(from, response));
    }
}

/// Check what a freeze, immediate or at a time, passes to the application
fn freeze(objects: HeaderCollection<'_>) -> Iin2 {
    let (mut iin2, mut timing) = (Iin2::default(), None);
    let function = objects.function();
    let at_time = matches!(
        function,
        FunctionCode::FreezeAtTime | FunctionCode::FreezeAtTimeNoResponse
    );
    let mut selector = Selector::new(function);
    for header in objects.iter() {
        if at_time {
            match freeze_time(&mut timing, &header) {
                Ok(time) => {
                    black_box(time);
                }
                Err(refusal) => iin2 |= selector.refuse(refusal),
            }
        }
        match selector.select::<FreezeTarget>(header) {
            Ok(indices) => {
                black_box(indices);
            }
            Err(err) => iin2 |= err,
        }
    }
    iin2
}
