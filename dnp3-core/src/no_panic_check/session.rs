// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Links an outstation's session steps with configurations, databases, bytes received and times the
//! compiler can't know.
//!
//! Checked, for a channel of 1 to 3 outstations on a stream or UDP:
//!
//! - [`poll`]: everything `Session::poll` does. That's the receive side, the timers, the selection
//!   and writing of a held READ and of unsolicited responses, with the walks of the static points
//!   and the attributes, and the formatting of frames
//! - [`written`] and [`received`]: what the I/O code reports back, with any count of bytes read
//! - [`begin`] and [`end`]: the start and the end of a session
//! - [`Steps::run`]: the functions `Input::handle` calls to receive, parse and classify a fragment,
//!   to check a request and to answer it or go on after a confirm
//!
//! `Input::handle` itself is called between the polls but isn't checked, since an `async fn` checks
//! that it isn't polled again once it's done. So code written directly in the async functions isn't
//! covered, nor are the callbacks or storing a written attribute, which allocates. `handle` leaves
//! the session in the states a request does, which the next poll starts from.
//!
//! Only built without logging, since the check can't see into a logger. The callbacks here can't
//! panic.

use core::future::{Future, ready};
use core::hint::black_box;
use core::num::NonZeroU16;
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use core::time::Duration;

use super::Source;
use super::respond::{add, class_zero_config, event_buffer_config, fragment_addr, update};
use crate::app::attr::Attribute;
use crate::app::control::{CommandStatus, Group12Var1};
use crate::app::{BufferSize, Period, Timestamp};
use crate::driver::{Action, Input, MonotonicTime, Now, PhysAddr, Read, Transmit};
use crate::link::header::{BroadcastConfirmMode, Destination, FrameInfo, FrameType};
use crate::link::{EndpointAddress, LinkErrorMode, LinkReadMode};
use crate::outstation::database::{Database, DatabaseAccess};
use crate::outstation::session::no_panic_steps::Steps;
use crate::outstation::{
    ApplicationIin, ChannelConfig, Outstation, OutstationApplication, OutstationConfig,
    OutstationSetup, OutstationTransport, Session, UnsolicitedHold,
};
use crate::transport::Fragment;

type Core = Outstation<App, Database>;
type OutstationSession<'a> = Session<'a, App, Database>;

/// An application that supports what changes the session or its database, with answers the
/// compiler can't know
struct App(u8);

impl App {
    fn bit(&self, bit: u8) -> bool {
        black_box(self.0) & 1u8.wrapping_shl(bit.into()) != 0
    }
}

impl OutstationApplication for App {
    fn application_iin(&self) -> ApplicationIin {
        ApplicationIin {
            need_time: self.bit(0),
            local_control: self.bit(1),
            device_trouble: self.bit(2),
            config_corrupt: self.bit(3),
        }
    }

    fn current_time(&self) -> Option<Timestamp> {
        self.bit(4).then(|| Timestamp::new(black_box(0)))
    }

    fn support_write_analog_dead_bands(&mut self) -> bool {
        self.bit(5)
    }

    fn support_assign_class(&mut self) -> bool {
        self.bit(5)
    }

    fn write_device_attr(&mut self, _attr: Attribute) -> impl Future<Output = bool> {
        ready(self.bit(6))
    }

    fn select_crob(
        &mut self,
        _control: Group12Var1,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> impl Future<Output = CommandStatus> {
        ready(if self.bit(7) {
            CommandStatus::Success
        } else {
            CommandStatus::NotSupported
        })
    }
}

#[no_panic::no_panic]
#[inline(never)]
fn poll<'a>(session: &'a mut OutstationSession<'_>, now: Now) -> Action<'a, Core> {
    session.poll(now)
}

#[no_panic::no_panic]
#[inline(never)]
fn written(tx: Transmit<'_, Core>, now: Now) {
    black_box(tx.chunk().bytes());
    tx.written(now);
}

/// Copy as much of `bytes` as fits into the read's space, and report `count` bytes
#[no_panic::no_panic]
#[inline(never)]
fn received(mut read: Read<'_, Core>, bytes: &[u8], count: usize, source: PhysAddr) {
    for (space, byte) in read.space().iter_mut().zip(bytes) {
        *space = *byte;
    }
    read.received(count, source);
}

#[no_panic::no_panic]
#[inline(never)]
fn begin(outstation: &mut Core, master: Option<EndpointAddress>) -> OutstationSession<'_> {
    outstation.begin_session(master)
}

#[no_panic::no_panic]
#[inline(never)]
fn end(session: OutstationSession<'_>) {
    drop(session);
}

fn handle(input: Input<'_, Core>, now: Now) {
    let mut context = Context::from_waker(Waker::noop());
    let result = pin!(input.handle(now)).poll(&mut context);
    black_box(matches!(result, Poll::Ready(())));
}

/// Every duration, not only whole milliseconds, whose narrower range the optimizer would use
fn duration(source: &mut Source) -> Duration {
    Duration::from_nanos(source.u64()).saturating_add(Duration::from_secs(source.u64()))
}

pub(super) fn period(source: &mut Source) -> Period {
    Period::saturating(duration(source))
}

/// What `value` draws, or none
pub(super) fn maybe<T, F: FnOnce(&mut Source) -> T>(source: &mut Source, value: F) -> Option<T> {
    if source.bool() {
        Some(value(source))
    } else {
        None
    }
}

fn hold(source: &mut Source) -> UnsolicitedHold {
    let hold = UnsolicitedHold::new(period(source));
    match NonZeroU16::new(source.u16()) {
        Some(count) => hold.or_count(count),
        None => hold,
    }
}

fn config(source: &mut Source) -> OutstationConfig {
    OutstationConfig::new(EndpointAddress::raw(source.u16()))
        .master_address(EndpointAddress::raw(source.u16()))
        .solicited_buffer_size(BufferSize::saturating(source.u16().into()))
        .unsolicited_buffer_size(BufferSize::saturating(source.u16().into()))
        .confirm_timeout(period(source))
        .select_timeout(period(source))
        .respond_to_self_address(source.bool())
        .process_broadcast(source.bool())
        .support_unsolicited(source.bool())
        .respond_to_any_master(source.bool())
        .max_unsolicited_retries(maybe(source, |x| x.len()))
        .unsolicited_retry_delay(period(source))
        .unsolicited_hold(maybe(source, hold))
        .max_controls_per_request(maybe(source, |x| x.u16()))
        .max_non_read_headers(source.u16())
        .parse_zero_length_strings(source.bool())
}

fn database(source: &mut Source) -> Database {
    let mut db = Database::create(
        source.u16(),
        class_zero_config(source),
        event_buffer_config(source),
    );
    for _ in 0..source.u16() {
        add(&mut db, source);
    }
    for attr in source.many(super::encode::attribute) {
        black_box(db.define_attr(Default::default(), attr).is_ok());
    }
    db
}

fn transport(source: &mut Source) -> OutstationTransport {
    match source.u8() % 4 {
        0 => OutstationTransport::stream(LinkErrorMode::Close),
        1 => OutstationTransport::stream(LinkErrorMode::Discard),
        2 => OutstationTransport::connected_udp(LinkReadMode::Datagram),
        _ => OutstationTransport::connected_udp(LinkReadMode::Stream),
    }
}

pub(super) fn now(source: &mut Source) -> Now {
    let time = MonotonicTime::from_elapsed(duration(source));
    Now::new(time, maybe(source, |source| Timestamp::new(source.u64())))
}

fn step(session: &mut OutstationSession<'_>, source: &mut Source) {
    // a change to a database between polls
    if source.bool() {
        let address = EndpointAddress::raw(source.u16());
        if let Some(db) = session.manage().database(address) {
            update(db, source);
        }
    }
    let now = now(source);
    match poll(session, now) {
        Action::Transmit { tx, .. } => written(tx, now),
        Action::Input { input, .. } => handle(input, now),
        Action::Wait { read, deadline, .. } => {
            black_box(deadline);
            let length = source.len();
            let count = usize::try_from(source.u64()).unwrap_or(usize::MAX);
            received(read, source.take(length), count, source.phys_addr());
        }
        Action::Close { fault, .. } => {
            black_box(fault);
        }
    }
}

fn sessions(source: &mut Source) {
    let mut setup = OutstationSetup::new();
    for _ in 0..=source.u8() % 3 {
        let station = (config(source), database(source), App(source.u8()));
        black_box(
            setup
                .add_outstation(station.0, station.1, station.2)
                .is_ok(),
        );
    }
    let channel = ChannelConfig::default()
        .rx_buffer_size(BufferSize::saturating(source.u16().into()))
        .keep_alive(maybe(source, period));
    let mut outstation = Core::new(&channel, setup, transport(source), now(source).monotonic);
    for _ in 0..source.u8() {
        let master = maybe(source, |source| EndpointAddress::raw(source.u16()));
        let mut session = begin(&mut outstation, master);
        for _ in 0..source.len() {
            step(&mut session, source);
        }
        end(session);
    }
}

fn destination(source: &mut Source) -> Destination {
    match source.u8() % 4 {
        0 => Destination::Station(EndpointAddress::raw(source.u16())),
        1 => Destination::Broadcast(BroadcastConfirmMode::Optional),
        2 => Destination::Broadcast(BroadcastConfirmMode::Mandatory),
        _ => Destination::Broadcast(BroadcastConfirmMode::NotRequired),
    }
}

fn requests(source: &mut Source) {
    let (keep_alive, time) = (maybe(source, period), now(source).monotonic);
    let mut steps = Steps::new(
        &config(source),
        keep_alive,
        database(source),
        App(source.u8()),
        time,
    );
    for _ in 0..source.len() {
        let data = source.bytes();
        let from = fragment_addr(source);
        let info = FrameInfo::new(from.link, destination(source), FrameType::Data, from.phys);
        let fragment = Fragment { info, data: &data };
        steps.run(fragment, now(source).monotonic);
    }
}

#[test]
fn outstation_sessions_with_unknown_input() {
    let data = black_box(super::input());
    let mut source = Source(&data);
    sessions(&mut source);
    requests(&mut source);
}
