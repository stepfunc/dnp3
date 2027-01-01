// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Links a master's whole session with associations, polls, requests, bytes received, times and
//! answers of the application that the compiler can't know.
//!
//! The functions marked `no_panic` are the entry points, and everything they call is checked with
//! them, for every input: the link fails if the optimizer can't remove every path to a panic from
//! one of them. Checked, for a master with up to 3 associations on a stream or UDP:
//!
//! - [`poll`]: everything `Session::poll` does. That's the receive side, the choice of the next
//!   task, response timeouts, and the formatting of requests, confirms and their frames
//! - [`written`] and [`received`]: what the I/O code reports back, with any count of bytes read
//! - [`begin`] and [`end`]: the start and the end of a session, which fails what was in progress
//! - [`request`]: queuing a request that the application made
//! - [`handle`]: everything `Input::handle` does with a fragment: parsing it, matching a response to
//!   its request and checking it, passing its measurements to a reader that reads them all, the
//!   calls to the application, what its answers lead to, and what the master does next. Only with
//!   plain callbacks (`blocking`)
//!
//! It's linked in two builds:
//!
//! - blocking, without file transfer: all of the above
//! - async, with every default feature: all but `handle`
//!
//! With file transfer `handle` allocates, for a directory's listing and the information about a
//! file, so it can't be checked whole. Reading the responses to its file requests is checked apart
//! from a session, in `src/no_panic_check/responses.rs`, but not how a session hands each to its
//! task.
//!
//! Also not checked: adding associations and polls and building a request, which allocate, and
//! removing an association, which the optimizer doesn't show can't panic. Neither build has logging, since the check can't see into a logger. The callbacks here
//! can't panic. It uses the public API only, and shares the modules that draw values from the input
//! with the harnesses inside the crate (`src/no_panic_check`).
//!
//! The library has two functions inlined for this check only, `ReadProgress::on_fragment` and
//! `Started::on_response`. The optimizer removes their paths to a panic too late to tell their
//! caller, so the link would fail though neither can panic.

#![cfg(dnp3_no_panic)]

use core::hint::black_box;
use core::num::NonZeroU16;
#[cfg(not(feature = "blocking"))]
use core::pin::pin;
#[cfg(not(feature = "blocking"))]
use core::task::{Context, Waker};

use dnp3_core::app::{BufferSize, FunctionCode, RetryStrategy, Sequence, Timestamp};
use dnp3_core::driver::{
    Action, EndReason, Input, LinkIdentity, MonotonicTime, Now, PhysAddr, Read, Transmit,
};
use dnp3_core::link::{EndpointAddress, LinkErrorMode, LinkReadMode};
use dnp3_core::master::*;
use dnp3_core::{app, driver, master};

use input::Source;
use reader::Reads;
use requests::{classes, commands, dead_band_header, event_classes, read};
use times::{duration, maybe, now, period};

#[path = "../src/no_panic_check/attributes.rs"]
mod attributes;
#[cfg(feature = "file-transfer")]
#[path = "../src/no_panic_check/files.rs"]
mod files;
#[path = "../src/no_panic_check/input.rs"]
mod input;
#[path = "../src/no_panic_check/reader.rs"]
mod reader;
#[path = "../src/no_panic_check/requests.rs"]
mod requests;
#[path = "../src/no_panic_check/times.rs"]
mod times;

type Core = Master<Reads, Sink>;
type MasterSession<'a> = Session<'a, Reads, Sink>;

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl FileReader for Reads {
    fn opened(&mut self, size: u32) -> FileAction {
        black_box(size);
        FileAction::Continue
    }

    async fn block_received(&mut self, block: u32, data: &[u8]) -> FileAction {
        black_box((block, data));
        FileAction::Continue
    }

    fn aborted(&mut self, err: FileError) {
        black_box(err);
    }

    fn completed(&mut self) {}
}

/// An application that answers with values the compiler can't know, so the optimizer keeps the code
/// for every answer
impl MasterApplication for Reads {
    type RequestReader = Self;
    type FileReader = Self;

    fn current_time(&self, clock_time: Option<Timestamp>) -> Option<Timestamp> {
        black_box(clock_time)
    }

    fn on_task_start(&mut self, task_type: TaskType, function: FunctionCode, seq: Sequence) {
        black_box((task_type, function, seq));
    }

    fn on_task_success(&mut self, task_type: TaskType, function: FunctionCode, seq: Sequence) {
        black_box((task_type, function, seq));
    }

    fn on_task_fail(&mut self, task_type: TaskType, error: TaskError) {
        black_box((task_type, error));
    }

    fn on_unsolicited_response(&mut self, is_duplicate: bool, seq: Sequence) {
        black_box((is_duplicate, seq));
    }
}

/// Hands every result to `black_box`
struct Sink;

impl Completions for Sink {
    type Sink<T> = Self;
}

impl<T> Complete<T> for Sink {
    fn complete(self, value: T) {
        black_box(&value);
    }
}

#[no_panic::no_panic]
#[inline(never)]
fn poll<'a>(session: &'a mut MasterSession<'_>, now: Now) -> Action<'a, Core> {
    session.poll(now)
}

#[no_panic::no_panic]
#[inline(never)]
fn written(tx: Transmit<'_, Core>, now: Now) {
    black_box(tx.chunk().bytes());
    tx.written(now);
}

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
fn begin(master: &mut Core, identity: Option<LinkIdentity>) -> MasterSession<'_> {
    master.begin_session(identity)
}

#[no_panic::no_panic]
#[inline(never)]
fn request(
    session: &mut MasterSession<'_>,
    address: EndpointAddress,
    request: UserRequest<Reads, Sink>,
) {
    black_box(session.request(address, request).is_ok());
}

#[no_panic::no_panic]
#[inline(never)]
fn end(session: MasterSession<'_>, reason: EndReason, address: EndpointAddress) {
    black_box(session.end(reason).refusal(address));
}

#[cfg(feature = "blocking")]
#[no_panic::no_panic]
#[inline(never)]
fn handle(input: Input<'_, Core>, now: Now) {
    input.handle(now);
}

/// Not checked: an `async fn` checks that it isn't polled again once it's done. It leaves the
/// session in the states that a response does, which the next poll starts from
#[cfg(not(feature = "blocking"))]
fn handle(input: Input<'_, Core>, now: Now) {
    let mut context = Context::from_waker(Waker::noop());
    black_box(pin!(input.handle(now)).poll(&mut context).is_ready());
}

/// Any address but a reserved one, which an application can't construct
fn address(source: &mut Source) -> EndpointAddress {
    EndpointAddress::try_new(source.u16()).unwrap_or(EndpointAddress::try_new(1).unwrap())
}

fn time_sync(source: &mut Source) -> TimeSyncProcedure {
    source.pick(&[
        TimeSyncProcedure::Lan,
        TimeSyncProcedure::NonLan,
        TimeSyncProcedure::DirectWriteAbsTime,
    ])
}

fn association_config(source: &mut Source) -> AssociationConfig {
    AssociationConfig::default()
        .response_timeout(period(source))
        .disable_unsol_classes(event_classes(source))
        .enable_unsol_classes(event_classes(source))
        .startup_integrity_classes(classes(source))
        .auto_time_sync(maybe(source, time_sync))
        .auto_tasks_retry_strategy(RetryStrategy::new(period(source), period(source)))
        .keep_alive(maybe(source, period))
        .auto_integrity_scan_on_buffer_overflow(source.bool())
        .event_scan_on_events_available(event_classes(source))
        .max_queued_user_requests(NonZeroU16::new(source.u16()).unwrap_or(NonZeroU16::MIN))
}

#[cfg(feature = "file-transfer")]
fn file_config(source: &mut Source) -> FileReadConfig {
    FileReadConfig::new()
        .max_block_size(source.u16())
        .max_file_size(source.len())
}

#[cfg(feature = "file-transfer")]
fn file_request(source: &mut Source) -> UserRequest<Reads, Sink> {
    use files::{block_number, credentials, file_handle, open_mode, permissions};

    match source.u8() % 7 {
        0 => UserRequest::get_file_auth_key(credentials(source), Sink),
        1 => {
            let open =
                OpenFileRequest::new(source.string(), open_mode(source), permissions(source))
                    .auth_key(AuthKey::new(source.u32()))
                    .file_size(source.u32())
                    .max_block_size(source.u16());
            UserRequest::open_file(open, Sink)
        }
        2 => {
            let (handle, block) = (file_handle(source), block_number(source));
            UserRequest::write_file_block(handle, block, source.bytes(), Sink)
        }
        3 => UserRequest::close_file(file_handle(source), Sink),
        4 => UserRequest::get_file_info(source.string(), Sink),
        5 => {
            let (name, config) = (source.string(), file_config(source));
            let credentials = maybe(source, credentials);
            UserRequest::read_file(name, config, credentials, Reads)
        }
        _ => {
            let (name, config) = (source.string(), file_config(source));
            UserRequest::read_directory(name, config, maybe(source, credentials), Sink)
        }
    }
}

#[cfg(not(feature = "file-transfer"))]
fn file_request(_source: &mut Source) -> UserRequest<Reads, Sink> {
    UserRequest::warm_restart(Sink)
}

fn user_request(source: &mut Source) -> UserRequest<Reads, Sink> {
    match source.u8() % 11 {
        0 => UserRequest::read(read(source), Sink),
        1 => UserRequest::read_with(read(source), Reads, Sink),
        2 => {
            let function = FunctionCode::try_from(source.u8())
                .ok()
                .and_then(|function| EmptyResponseFunction::try_from(function).ok())
                .unwrap_or(EmptyResponseFunction::Write);
            UserRequest::expect_empty_response(function, requests::request(source), Sink)
        }
        3 => UserRequest::operate(CommandMode::DirectOperate, commands(source), Sink),
        4 => UserRequest::operate(CommandMode::SelectBeforeOperate, commands(source), Sink),
        5 => UserRequest::operate_no_ack(commands(source), Sink),
        6 => UserRequest::cold_restart(Sink),
        7 => UserRequest::synchronize_time(time_sync(source), Sink),
        8 => UserRequest::write_dead_bands(source.many(dead_band_header), Sink),
        9 => UserRequest::check_link_status(Sink),
        _ => file_request(source),
    }
}

fn setup(source: &mut Source) -> MasterSetup<Reads, Sink> {
    let mut setup = MasterSetup::new();
    for _ in 0..source.u8() % 4 {
        let (address, destination) = (address(source), source.phys_addr());
        let (config, app) = (association_config(source), Reads);
        let start = MonotonicTime::from_elapsed(duration(source));
        if let Ok(mut association) = setup.add_association(address, destination, config, app, start)
        {
            for _ in 0..source.u8() {
                black_box(association.add_poll(read(source), period(source), start));
            }
        }
    }
    setup
}

fn new_master(source: &mut Source) -> Core {
    let config = MasterConfig::new(address(source))
        .tx_buffer_size(BufferSize::saturating(source.u16().into()))
        .rx_buffer_size(BufferSize::saturating(source.u16().into()))
        .parse_zero_length_strings(source.bool());
    let setup = setup(source);
    match source.u8() % 4 {
        0 => Core::stream(&config, setup, LinkErrorMode::Close),
        1 => Core::stream(&config, setup, LinkErrorMode::Discard),
        2 => Core::udp(&config, setup, LinkReadMode::Datagram),
        _ => Core::udp(&config, setup, LinkReadMode::Stream),
    }
}

fn identity(source: &mut Source) -> Option<LinkIdentity> {
    let header = [(); 10].map(|()| source.u8());
    LinkIdentity::from_header(&header).ok()
}

fn step(session: &mut MasterSession<'_>, source: &mut Source) {
    if source.bool() {
        let address = address(source);
        request(session, address, user_request(source));
    }
    if source.bool() {
        let address = address(source);
        black_box(session.manage().remove_association(address).is_some());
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

#[test]
fn no_panic_master_sessions_with_unknown_input() {
    let data = black_box(input::input());
    let mut source = Source(&data);
    let mut master = new_master(&mut source);
    for _ in 0..source.u8() {
        let identity = identity(&mut source);
        let mut session = begin(&mut master, identity);
        for _ in 0..source.len() {
            step(&mut session, &mut source);
        }
        let reason = source.pick(&[EndReason::Disconnected, EndReason::Shutdown]);
        end(session, reason, address(&mut source));
    }
}
