// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Links a master's session steps with associations, polls, requests, bytes received and times the
//! compiler can't know.
//!
//! Checked, for a master with up to 3 associations on a stream or UDP:
//!
//! - [`poll`]: everything `Session::poll` does. That's the receive side, the choice of the next
//!   task, response timeouts, and the formatting of requests, confirms and their frames
//! - [`written`] and [`received`]: what the I/O code reports back, with any count of bytes read
//! - [`begin`] and [`end`]: the start and the end of a session, which fails what was in progress
//! - [`steps`]: the functions `Input::handle` calls to parse a fragment, to match a response to its
//!   request and check it, and to go on with the task or end it
//!
//! `Input::handle` itself can't be checked, since an `async fn` checks that it isn't polled again
//! once it's done. So code written directly in the async functions isn't covered, nor are the
//! callbacks, nor a directory's listing and the information about a file, which allocate. Passing
//! a response's measurements to the handler isn't either, but [`super::parsers`] checks the
//! extraction of each header. `handle` is called between the polls, for some inputs instead of
//! [`steps`], and leaves the session in the states a response does.
//!
//! Adding and removing associations and polls, and making requests, allocate, so they aren't
//! checked either. Only built without logging, since the check can't see into a logger. The
//! callbacks here can't panic.

use core::future::{Future, ready};
use core::hint::black_box;
use core::num::NonZeroU16;
use core::pin::pin;
use core::task::{Context, Waker};

use super::Source;
use super::encode::{
    block_number, classes, commands, credentials, dead_band_header, event_classes, file_handle,
    open_mode, permissions, read, request,
};
use super::session::{maybe, now, period};
use crate::app::{BufferSize, FunctionCode, ResponseHeader, RetryStrategy, Sequence, Timestamp};
use crate::driver::{Action, EndReason, Input, LinkIdentity, Now, PhysAddr, Read, Transmit};
use crate::link::constant::LINK_HEADER_LENGTH;
use crate::link::{EndpointAddress, LinkErrorMode, LinkReadMode};
use crate::master::*;

type Core = Master<App, Sink>;
type MasterSession<'a> = Session<'a, App, Sink>;

/// An application, and a reader of measurements and files, with answers the compiler can't know
struct App(u8);

impl App {
    fn bit(&self, bit: u8) -> bool {
        black_box(self.0) & 1u8.wrapping_shl(bit.into()) != 0
    }

    fn file_action(&self, bit: u8) -> FileAction {
        if self.bit(bit) {
            FileAction::Abort
        } else {
            FileAction::Continue
        }
    }
}

impl ReadHandler for App {
    fn end_fragment(
        &mut self,
        _read_type: ReadType,
        _header: ResponseHeader,
    ) -> impl Future<Output = ReadAction> {
        ready(if self.bit(0) {
            ReadAction::Abort
        } else {
            ReadAction::Continue
        })
    }
}

impl FileReader for App {
    fn opened(&mut self, size: u32) -> FileAction {
        black_box(size);
        self.file_action(1)
    }

    fn block_received(&mut self, block: u32, data: &[u8]) -> impl Future<Output = FileAction> {
        black_box((block, data));
        ready(self.file_action(2))
    }

    fn aborted(&mut self, err: FileError) {
        black_box(err);
    }

    fn completed(&mut self) {}
}

impl MasterApplication for App {
    type RequestReader = Self;
    type FileReader = Self;

    fn current_time(&self, clock_time: Option<Timestamp>) -> Option<Timestamp> {
        if self.bit(3) {
            clock_time
        } else {
            Some(Timestamp::new(black_box(0)))
        }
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
fn begin(master: &mut Core, identity: Option<LinkIdentity>) -> MasterSession<'_> {
    master.begin_session(identity)
}

#[no_panic::no_panic]
#[inline(never)]
fn end(session: MasterSession<'_>, reason: EndReason) {
    black_box(
        session
            .end(reason)
            .refusal(EndpointAddress::raw(black_box(1))),
    );
}

#[no_panic::no_panic]
#[inline(never)]
fn steps(input: Input<'_, Core>, now: Now) {
    input.run_steps(now);
}

fn handle(input: Input<'_, Core>, now: Now) {
    let mut context = Context::from_waker(Waker::noop());
    black_box(pin!(input.handle(now)).poll(&mut context).is_ready());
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

fn file_config(source: &mut Source) -> FileReadConfig {
    FileReadConfig::new()
        .max_block_size(source.u16())
        .max_file_size(source.len())
}

fn file_request(source: &mut Source) -> UserRequest<App, Sink> {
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
            UserRequest::read_file(name, config, credentials, App(source.u8()))
        }
        _ => {
            let (name, config) = (source.string(), file_config(source));
            UserRequest::read_directory(name, config, maybe(source, credentials), Sink)
        }
    }
}

fn user_request(source: &mut Source) -> UserRequest<App, Sink> {
    match source.u8() % 11 {
        0 => UserRequest::read(read(source), Sink),
        1 => UserRequest::read_with(read(source), App(source.u8()), Sink),
        2 => {
            let function = FunctionCode::try_from(source.u8())
                .ok()
                .and_then(|function| EmptyResponseFunction::try_from(function).ok())
                .unwrap_or(EmptyResponseFunction::Write);
            UserRequest::expect_empty_response(function, request(source), Sink)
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

fn setup(source: &mut Source) -> MasterSetup<App, Sink> {
    let mut setup = MasterSetup::new();
    for _ in 0..source.u8() % 4 {
        let (address, destination) = (EndpointAddress::raw(source.u16()), source.phys_addr());
        let (config, app) = (association_config(source), App(source.u8()));
        let start = now(source).monotonic;
        if let Ok(mut association) = setup.add_association(address, destination, config, app, start)
        {
            for _ in 0..source.u8() {
                black_box(association.add_poll(read(source), period(source), start));
            }
        }
    }
    setup
}

fn master(source: &mut Source) -> Core {
    let config = MasterConfig::new(EndpointAddress::raw(source.u16()))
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
    let mut header = [0; LINK_HEADER_LENGTH];
    for byte in &mut header {
        *byte = source.u8();
    }
    LinkIdentity::from_header(&header).ok()
}

fn step(session: &mut MasterSession<'_>, source: &mut Source) {
    if source.bool() {
        let address = EndpointAddress::raw(source.u16());
        black_box(session.request(address, user_request(source)).is_ok());
    }
    if source.bool() {
        let address = EndpointAddress::raw(source.u16());
        black_box(session.manage().remove_association(address).is_some());
    }
    let now = now(source);
    match poll(session, now) {
        Action::Transmit { tx, .. } => written(tx, now),
        Action::Input { input, .. } if source.bool() => steps(input, now),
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
fn master_sessions_with_unknown_input() {
    let data = black_box(super::input());
    let mut source = Source(&data);
    let mut master = master(&mut source);
    for _ in 0..source.u8() {
        let mut session = begin(&mut master, identity(&mut source));
        for _ in 0..source.len() {
            step(&mut session, &mut source);
        }
        let reason = source.pick(&[EndReason::Disconnected, EndReason::Shutdown]);
        end(session, reason);
    }
}
