// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Links an outstation's whole session with configurations, databases, bytes received, times and
//! answers of the application that the compiler can't know.
//!
//! The functions marked `no_panic` are the entry points, and everything they call is checked with
//! them, for every input: the link fails if the optimizer can't remove every path to a panic from
//! one of them. Checked, for a channel of 1 to 3 outstations on a stream or UDP:
//!
//! - [`poll`]: everything `Session::poll` does. That's the receive side, the timers, the selection
//!   and writing of a held READ and of unsolicited responses, with the walks of the static points
//!   and the attributes, and the formatting of frames
//! - [`written`] and [`received`]: what the I/O code reports back, with any count of bytes read
//! - [`begin`] and [`end`]: the start and the end of a session
//! - [`handle`]: everything `Input::handle` does with a fragment: parsing and checking a request,
//!   every function, the calls to the application, what its answers lead to, and the response. Only
//!   with plain callbacks (`blocking`)
//!
//! It's linked in three builds:
//!
//! - blocking, without device attributes: all of the above
//! - blocking, with device attributes: the same, but for storing one that a master wrote, which
//!   allocates. The application here refuses every one, so all that comes before is checked
//! - async, with every default feature: all but `handle`
//!
//! All three have file transfer, whose objects a request can carry, and double-bit inputs and
//! frozen counters, which the database here has.
//!
//! Neither has logging, since the check can't see into a logger. The callbacks here can't panic.
//! It uses the public API only, and shares the modules that draw values from the input with the
//! harnesses inside the crate (`src/no_panic_check`).

#![cfg(dnp3_no_panic)]

use core::hint::black_box;
use core::num::NonZeroU16;
#[cfg(not(feature = "blocking"))]
use core::pin::pin;
#[cfg(not(feature = "blocking"))]
use core::task::{Context, Poll, Waker};

use dnp3_core::app::attr::Attribute;
use dnp3_core::app::control::{
    CommandStatus, Group12Var1, Group41Var1, Group41Var2, Group41Var3, Group41Var4,
};
use dnp3_core::app::{BufferSize, Timestamp};
use dnp3_core::driver::{Action, Input, MonotonicTime, Now, PhysAddr, Read, Transmit};
use dnp3_core::link::{EndpointAddress, LinkErrorMode, LinkReadMode};
use dnp3_core::outstation::database::{Database, DatabaseAccess, DatabaseConfig};
use dnp3_core::outstation::{
    ApplicationIin, ChannelConfig, FreezeType, OperateType, Outstation, OutstationApplication,
    OutstationConfig, OutstationSetup, OutstationTransport, PointIndices, RequestError,
    RestartDelay, Session, UnsolicitedHold,
};
use dnp3_core::{app, driver, outstation};

use database::{add, class_zero_config, event_buffer_config, update};
use input::Source;
use times::{duration, maybe, now, period};

#[cfg(feature = "device-attributes")]
#[path = "../src/no_panic_check/attributes.rs"]
mod attributes;
#[path = "../src/no_panic_check/database.rs"]
mod database;
#[path = "../src/no_panic_check/input.rs"]
mod input;
#[path = "../src/no_panic_check/times.rs"]
mod times;

type Core = Outstation<App, Shared>;
type OutstationSession<'a> = Session<'a, App, Shared>;

/// A database that the application may change between two accesses, as one behind a mutex does: the
/// compiler knows nothing of it from the access before
struct Shared(Database);

impl DatabaseAccess for Shared {
    fn with_database<R>(&mut self, func: impl FnOnce(&mut Database) -> R) -> R {
        func(black_box(&mut self.0))
    }
}

/// An application that answers every callback with a value the compiler can't know
///
/// A callback left at its default always gives the same answer, so the optimizer would drop the
/// code for the other answers, and the check wouldn't see it.
struct App;

/// A value of a callback's answer that the compiler can't know
fn answer<T>(value: T) -> T {
    black_box(value)
}

fn status() -> CommandStatus {
    answer(CommandStatus::Success)
}

fn result() -> Result<(), RequestError> {
    answer(Ok(()))
}

fn restart_delay() -> Option<RestartDelay> {
    answer(None)
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl OutstationApplication for App {
    fn processing_delay_ms(&self) -> u16 {
        answer(0)
    }

    fn application_iin(&self) -> ApplicationIin {
        ApplicationIin {
            need_time: answer(false),
            local_control: answer(false),
            device_trouble: answer(false),
            config_corrupt: answer(false),
        }
    }

    fn current_time(&self) -> Option<Timestamp> {
        answer(false).then(|| Timestamp::new(answer(0)))
    }

    async fn write_absolute_time(&mut self, _time: Timestamp) -> Result<(), RequestError> {
        result()
    }

    async fn cold_restart(&mut self) -> Option<RestartDelay> {
        restart_delay()
    }

    async fn warm_restart(&mut self) -> Option<RestartDelay> {
        restart_delay()
    }

    async fn freeze_counter(
        &mut self,
        _indices: PointIndices,
        _freeze_type: FreezeType,
        _database: &mut impl DatabaseAccess,
    ) -> Result<(), RequestError> {
        result()
    }

    fn support_write_analog_dead_bands(&mut self) -> bool {
        answer(false)
    }

    fn support_assign_class(&mut self) -> bool {
        answer(false)
    }

    /// Always refused, which leaves out only the storing of an attribute, since that allocates
    async fn write_device_attr(&mut self, _attr: Attribute<'_>) -> bool {
        false
    }

    async fn select_crob(
        &mut self,
        _control: Group12Var1,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        status()
    }

    async fn operate_crob(
        &mut self,
        _control: Group12Var1,
        _index: u16,
        _op_type: OperateType,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        status()
    }

    async fn select_analog_output_i32(
        &mut self,
        _control: Group41Var1,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        status()
    }

    async fn operate_analog_output_i32(
        &mut self,
        _control: Group41Var1,
        _index: u16,
        _op_type: OperateType,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        status()
    }

    async fn select_analog_output_i16(
        &mut self,
        _control: Group41Var2,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        status()
    }

    async fn operate_analog_output_i16(
        &mut self,
        _control: Group41Var2,
        _index: u16,
        _op_type: OperateType,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        status()
    }

    async fn select_analog_output_f32(
        &mut self,
        _control: Group41Var3,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        status()
    }

    async fn operate_analog_output_f32(
        &mut self,
        _control: Group41Var3,
        _index: u16,
        _op_type: OperateType,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        status()
    }

    async fn select_analog_output_f64(
        &mut self,
        _control: Group41Var4,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        status()
    }

    async fn operate_analog_output_f64(
        &mut self,
        _control: Group41Var4,
        _index: u16,
        _op_type: OperateType,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        status()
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

#[cfg(feature = "blocking")]
#[no_panic::no_panic]
#[inline(never)]
fn handle(input: Input<'_, Core>, now: Now) {
    input.handle(now);
}

/// Not checked: an `async fn` checks that it isn't polled again once it's done. It leaves the
/// session in the states that a request does, which the next poll starts from
#[cfg(not(feature = "blocking"))]
fn handle(input: Input<'_, Core>, now: Now) {
    let mut context = Context::from_waker(Waker::noop());
    let result = pin!(input.handle(now)).poll(&mut context);
    black_box(matches!(result, Poll::Ready(())));
}

fn hold(source: &mut Source) -> UnsolicitedHold {
    let hold = UnsolicitedHold::new(period(source));
    match NonZeroU16::new(source.u16()) {
        Some(count) => hold.or_count(count),
        None => hold,
    }
}

/// Any address but a reserved one, which an application can't construct
fn address(source: &mut Source) -> EndpointAddress {
    EndpointAddress::try_new(source.u16()).unwrap_or(EndpointAddress::try_new(1).unwrap())
}

fn config(source: &mut Source) -> OutstationConfig {
    OutstationConfig::new(address(source))
        .master_address(address(source))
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

#[cfg(feature = "device-attributes")]
fn define_attributes(db: &mut Database, source: &mut Source) {
    for attr in source.many(attributes::attribute) {
        black_box(db.define_attr(Default::default(), attr).is_ok());
    }
}

#[cfg(not(feature = "device-attributes"))]
fn define_attributes(_db: &mut Database, _source: &mut Source) {}

fn new_database(source: &mut Source) -> Database {
    let mut db = Database::new(
        DatabaseConfig::new(event_buffer_config(source))
            .class_zero(class_zero_config(source))
            .max_read_selection(source.u16()),
    );
    for _ in 0..source.u16() {
        add(&mut db, source);
    }
    define_attributes(&mut db, source);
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

fn step(session: &mut OutstationSession<'_>, source: &mut Source) {
    // a change to a database between polls
    if source.bool() {
        let address = address(source);
        if let Some(db) = session.manage().database(address) {
            update(&mut db.0, source);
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
        let station = (config(source), Shared(new_database(source)), App);
        black_box(
            setup
                .add_outstation(station.0, station.1, station.2)
                .is_ok(),
        );
    }
    let channel = ChannelConfig::default()
        .rx_buffer_size(BufferSize::saturating(source.u16().into()))
        .keep_alive(maybe(source, period));
    let mut outstation = Core::new(
        &channel,
        setup,
        transport(source),
        MonotonicTime::from_elapsed(duration(source)),
    );
    for _ in 0..source.u8() {
        let master = maybe(source, address);
        let mut session = begin(&mut outstation, master);
        for _ in 0..source.len() {
            step(&mut session, source);
        }
        end(session);
    }
}

#[test]
fn no_panic_outstation_sessions_with_unknown_input() {
    let data = black_box(input::input());
    sessions(&mut Source(&data));
}
