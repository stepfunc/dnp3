// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Checks that run the master core directly, without dnp3's Tokio I/O loop

use crate::driver::token::commit;
use crate::link::LinkReadMode;
use crate::link::parser::LinkIdentity;
use crate::master::MasterSetup;
use crate::master::session::core_harness::link_status_request_from;
use crate::master::session::core_harness::stream_master;
use alloc::rc::Rc;
use core::assert_matches;
use core::cell::Cell;
use core::future::Future;
use core::marker::PhantomData;
use core::mem;
use core::num::{NonZeroU16, NonZeroUsize};
use core::pin::pin;
use core::task::Poll;
use core::time::Duration;

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, TryRecvError};

use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

use super::core::{Master, Session};
use super::core_harness::{
    link_status_from, read_input, response_frames, session_ends, write_transmission,
};
use crate::app::control::{Group12Var1, OpType};
use crate::app::generated::count::CountVariation;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::ParsedFragment;
use crate::app::{
    BufferSize, EventClasses, FileStatus, FunctionCode, Group70Var4, Group70Var5, Iin, Iin1, Iin2,
    Period, ResponseHeader, RetryStrategy, Sequence, Timestamp, Variation,
};
use crate::driver::PhysAddr;
use crate::driver::token::Action;
use crate::link::header::{ControlField, Header};
use crate::link::{EndpointAddress, LinkErrorMode, test_data};
use crate::master::association::AssociationConfig;
use crate::master::completion::Completions;
use crate::master::error::{
    BadEncoding, CommandError, PollErrorDetail, TaskErrorDetail, TimeSyncError,
};
use crate::master::poll::PollId;
use crate::master::request::{
    Classes, CommandBuilder, CommandHeaders, CommandMode, CommandSupport, ReadRequest,
    TimeSyncProcedure,
};
use crate::master::tasks::file::directory::DirectoryResult;
use crate::master::test_fixtures::{NullHandler, TestCompletions, TestSink, null, test_result};
use crate::master::tests::harness::requests::{
    class_0_request, delay_measure_response, empty_response, free_format_response, unsol_confirm,
    unsol_null, with_con,
};
use crate::master::{
    BlockNumber, FileAction, FileError, FileHandle, FileReadConfig, FileReader, MasterApplication,
    MasterConfig, NoReader, ReadAction, ReadHandler, ReadType, TaskError, TaskType, UserRequest,
};
use crate::transport::sequence::Sequence as TransportSequence;
use crate::transport::writer::{Chunk, Transmission};
use crate::util::clock::{MonotonicTime, Now};
use crate::util::end::EndReason;
use crate::util::test_support::{
    MASTER_REPLY, MASTER_REQUEST, OUTSTATION_REQUEST, Sent, WallClockBound, feed, fill, named_case,
    poll_once, proptest_config,
};

const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);
const HANDLE: u32 = 7;

/// The time the tests start at
const START: Now = Now::new(MonotonicTime::from_elapsed(Duration::ZERO), None);

/// The default response timeout of an association
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);

/// The time `delay` after [`START`]
fn after(delay: Duration) -> Now {
    Now::new(START.monotonic.saturating_add(delay), None)
}

/// A clock whose monotonic and wall times change only when told to, for tests whose callbacks
/// take time
struct TestClock {
    now: Cell<MonotonicTime>,
    wall: Cell<Option<Timestamp>>,
}

impl TestClock {
    fn new() -> Self {
        Self::with_wall_time(None)
    }

    fn with_wall_time(wall: Option<Timestamp>) -> Self {
        Self {
            now: Cell::new(START.monotonic),
            wall: Cell::new(wall),
        }
    }

    fn advance(&self, delay: Duration) {
        self.now.set(self.now.get().saturating_add(delay));
    }

    /// The time to pass the core
    fn now(&self) -> Now {
        Now::new(self.now.get(), self.wall.get())
    }
}

/// A UDP master with `config`, reading whole datagrams, with no associations
fn udp_master<A: MasterApplication, S: Completions>(config: &MasterConfig) -> Master<A, S> {
    Master::udp(config, MasterSetup::new(), LinkReadMode::Datagram)
}

/// The master's configuration: requests fit one frame
fn master_config() -> MasterConfig {
    MasterConfig::new(EndpointAddress::raw(1)).tx_buffer_size(BufferSize::min())
}

/// A core with one quiet association, whose application is `app`
fn core<A: MasterApplication>(app: A) -> Master<A, TestCompletions> {
    core_with(app, AssociationConfig::quiet())
}

/// A core with one association with `config`, whose application is `app`, added at [`START`], for
/// a session to begin then
fn core_with<A: MasterApplication, S: Completions>(
    app: A,
    config: AssociationConfig,
) -> Master<A, S> {
    core_configured(&master_config(), app, config)
}

/// A core with `master`'s configuration and one association with `config`, whose application is
/// `app`, added at [`START`], for a session to begin then
fn core_configured<A: MasterApplication, S: Completions>(
    master: &MasterConfig,
    app: A,
    config: AssociationConfig,
) -> Master<A, S> {
    let mut core = stream_master(master);
    core.manage()
        .add_association(OUTSTATION, PhysAddr::NONE, config, app, START.monotonic)
        .unwrap();
    core
}

/// What a poll returned, leaving any transmission staged and any input unhandled
#[derive(Debug, PartialEq)]
enum Polled {
    Transmit,
    Input,
    Wait(Option<MonotonicTime>),
    Close,
}

/// Poll the core at `now`, without doing what it returns
fn poll<A: MasterApplication, S: Completions>(session: &mut Session<'_, A, S>, now: Now) -> Polled {
    match session.poll(now) {
        Action::Transmit { .. } => Polled::Transmit,
        Action::Input { .. } => Polled::Input,
        Action::Wait { deadline, .. } => Polled::Wait(deadline),
        Action::Close { .. } => Polled::Close,
    }
}

/// What a poll at `now` returns when it ran the application's callbacks and has more to do: a wait
/// that is over as it begins, for a poll that brings the time after them
fn due(now: Now) -> Polled {
    Polled::Wait(Some(now.monotonic))
}

/// The OPEN response that grants the file
fn open_response(seq: u8) -> Vec<u8> {
    free_format_response(
        Sequence::new(seq),
        &Group70Var4 {
            file_handle: HANDLE,
            file_size: 3,
            max_block_size: 64,
            request_id: 0,
            status_code: FileStatus::Success,
            text: b"",
        },
    )
}

/// The READ response with the file's one block
fn last_block_response(seq: u8) -> Vec<u8> {
    free_format_response(
        Sequence::new(seq),
        &Group70Var5 {
            file_handle: HANDLE,
            block_number: 0x8000_0000,
            file_data: b"abc",
        },
    )
}

/// Write the request the core staged at `now`, returning what it was
fn send<A: MasterApplication, S: Completions>(session: &mut Session<'_, A, S>, now: Now) -> Sent {
    write_transmission(session, now).1
}

/// Give the core's reads `frames` at `now`, and handle the input they complete in one poll
fn receive_frames<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    frames: &[u8],
    now: Now,
) {
    let input = read_input(session, now, frames).expect("the frames held no input");
    let fut = pin!(input.handle(now));
    assert_eq!(poll_once(fut), Poll::Ready(()));
}

/// Pass the outstation's fragment to the core at `now`, which handles it in one poll
fn receive<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    fragment: &[u8],
    now: Now,
) {
    let frames = response_frames(OUTSTATION, &mut TransportSequence::default(), fragment);
    receive_frames(session, &frames, now);
}

/// Neither `Send` nor `'static`, and holds `!Send` state across an await
struct LocalReader<'a> {
    blocks: Rc<Cell<usize>>,
    data: &'a mut Vec<u8>,
}

impl ReadHandler for LocalReader<'_> {
    async fn begin_fragment(&mut self, _read_type: ReadType, _header: ResponseHeader) {
        let blocks = self.blocks.clone();
        core::future::ready(()).await;
        drop(blocks);
    }
}

impl FileReader for LocalReader<'_> {
    fn opened(&mut self, _size: u32) -> FileAction {
        FileAction::Continue
    }

    async fn block_received(&mut self, _block_num: u32, data: &[u8]) -> FileAction {
        let blocks = self.blocks.clone();
        core::future::ready(()).await;
        blocks.set(blocks.get().saturating_add(1));
        self.data.extend_from_slice(data);
        FileAction::Continue
    }

    fn aborted(&mut self, _err: FileError) {}

    fn completed(&mut self) {}
}

/// Neither `Send` nor `'static`, holds `!Send` state across an await, and reads with
/// [`LocalReader`]s
struct LocalApplication<'a> {
    fragments: Rc<Cell<usize>>,
    log: &'a mut Vec<ReadType>,
}

impl ReadHandler for LocalApplication<'_> {
    async fn end_fragment(&mut self, read_type: ReadType, _header: ResponseHeader) -> ReadAction {
        let fragments = self.fragments.clone();
        core::future::ready(()).await;
        fragments.set(fragments.get().saturating_add(1));
        self.log.push(read_type);
        ReadAction::Continue
    }
}

impl<'a> MasterApplication for LocalApplication<'a> {
    type RequestReader = LocalReader<'a>;
    type FileReader = LocalReader<'a>;
}

/// An unsolicited response with sequence `seq` and no objects
fn null_unsolicited(seq: u8) -> Vec<u8> {
    vec![0xD0 | seq, 0x82, 0x00, 0x00]
}

// a build check: a `Send` or `'static` bound left on the core, on the application or its readers,
// or on the futures of their callbacks or of a response task stops this from compiling
#[test]
fn core_runs_a_borrowed_application_and_reader_that_are_not_send() {
    let _bound = WallClockBound::new();
    let blocks = Rc::new(Cell::new(0));
    let fragments = Rc::new(Cell::new(0));
    let mut data = Vec::new();
    let mut log = Vec::new();
    {
        let reader = LocalReader {
            blocks: blocks.clone(),
            data: &mut data,
        };
        let app = LocalApplication {
            fragments: fragments.clone(),
            log: &mut log,
        };
        let mut master = core(app);
        let mut session = master.begin_session(None);
        let config = FileReadConfig::default();
        session
            .request(
                OUTSTATION,
                UserRequest::read_file("f.txt".to_string(), config, None, Box::new(reader)),
            )
            .unwrap();

        send(&mut session, START);
        receive(&mut session, &open_response(0), START);
        send(&mut session, START);
        receive(&mut session, &last_block_response(1), START);
        // the unsolicited response reaches the application while the read waits for its CLOSE
        send(&mut session, START);
        receive(&mut session, &null_unsolicited(0), START);
    }
    assert_eq!(blocks.get(), 1);
    assert_eq!(data, b"abc");
    assert_eq!(fragments.get(), 1);
    assert_eq!(log, [ReadType::Unsolicited]);
}

/// A reader that holds a large value, so a task that holds it inline is large
struct LargeReader {
    _bytes: [u8; 256],
}

impl ReadHandler for LargeReader {}

impl FileReader for LargeReader {
    fn opened(&mut self, _size: u32) -> FileAction {
        FileAction::Continue
    }

    fn block_received(
        &mut self,
        _block_num: u32,
        _data: &[u8],
    ) -> impl Future<Output = FileAction> {
        core::future::ready(FileAction::Continue)
    }

    fn aborted(&mut self, _err: FileError) {}

    fn completed(&mut self) {}
}

/// An application whose readers are [`LargeReader`]s, and whose callbacks are ready at once
struct LargeReaders;

impl ReadHandler for LargeReaders {}

impl MasterApplication for LargeReaders {
    type RequestReader = LargeReader;
    type FileReader = LargeReader;
}

/// The most the future that handles input may take for an application whose callbacks are ready
/// at once, as the bindings' are: its size with `std` and `tracing`, so any growth shows up here.
/// The readers' size doesn't count, so a large one can't make every input's future larger
const HANDLE_INPUT_FUTURE_BUDGET: usize = 1008;

#[test]
fn handle_input_future_fits_its_budget() {
    let _bound = WallClockBound::new();
    let mut master = core(LargeReaders);
    let mut session = master.begin_session(None);
    let frames = response_frames(
        OUTSTATION,
        &mut TransportSequence::default(),
        &open_response(0),
    );
    let input = read_input(&mut session, START, &frames).unwrap();
    let fut = input.handle(START);
    let size = core::mem::size_of_val(&fut);
    assert!(size <= HANDLE_INPUT_FUTURE_BUDGET, "{size} bytes");
}

/// Wall times for a scripted clock, unlike the system time
const FIRST_WALL_TIME: Timestamp = Timestamp::new(1_000_000);
const SECOND_WALL_TIME: Timestamp = Timestamp::new(2_000_000);

/// Queue a time sync with `procedure`, returning the receiver of its outcome
fn queue_time_sync<A: MasterApplication>(
    session: &mut Session<'_, A, TestCompletions>,
    procedure: TimeSyncProcedure,
) -> Receiver<Result<(), TimeSyncError>> {
    let (promise, rx) = test_result();
    session
        .request(
            OUTSTATION,
            UserRequest::synchronize_time(procedure, promise),
        )
        .unwrap();
    rx
}

/// Write the request the core staged at `now`, returning its function and the time it carries,
/// if it carries one
fn send_request<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    now: Now,
) -> (FunctionCode, Option<Timestamp>) {
    let Sent::Fragment(bytes) = send(session, now) else {
        panic!("not a fragment");
    };
    let request = ParsedFragment::parse(ParseOptions::default(), &bytes)
        .unwrap()
        .to_request()
        .unwrap();
    let header = request.objects.ok().and_then(|x| x.get_only_header().ok());
    let time = match header.as_ref().and_then(|x| x.count()) {
        Some(CountVariation::Group50Var1(seq)) => seq.single().map(|x| x.time),
        Some(CountVariation::Group50Var3(seq)) => seq.single().map(|x| x.time),
        _ => None,
    };
    (request.header.function, time)
}

// catches a time sync that reuses the wall time it read at the start, or gives the application a
// time that isn't the clock's
#[test]
fn non_lan_time_sync_writes_the_wall_time_read_after_the_delay_measurement() {
    let _bound = WallClockBound::new();
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let _rx = queue_time_sync(&mut session, TimeSyncProcedure::NonLan);

    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::DelayMeasure, None)
    );
    clock.wall.set(Some(SECOND_WALL_TIME));
    clock.advance(Duration::from_millis(200));
    receive(
        &mut session,
        &delay_measure_response(Sequence::new(0), 100),
        clock.now(),
    );
    // half of the 200 ms round trip less the outstation's 100 ms
    let expected = SECOND_WALL_TIME.checked_add(Duration::from_millis(50));
    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::Write, expected)
    );
}

// catches a time sync that keeps the wall time it read at the start instead of reading the clock
// again after the delay measurement
#[test]
fn non_lan_time_sync_fails_when_the_clock_has_no_wall_time_after_the_delay_measurement() {
    let _bound = WallClockBound::new();
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let rx = queue_time_sync(&mut session, TimeSyncProcedure::NonLan);

    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::DelayMeasure, None)
    );
    clock.wall.set(None);
    clock.advance(Duration::from_millis(200));
    receive(
        &mut session,
        &delay_measure_response(Sequence::new(0), 100),
        clock.now(),
    );
    assert_eq!(
        rx.try_recv().unwrap(),
        Err(TaskErrorDetail::SystemTimeNotAvailable.into())
    );
}

// catches a LAN time sync that records the system time instead of the clock's wall time, reads
// the clock again at the response, or corrects the recorded time for the time since
#[test]
fn lan_time_sync_records_the_wall_time_of_the_clock() {
    let _bound = WallClockBound::new();
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let _rx = queue_time_sync(&mut session, TimeSyncProcedure::Lan);

    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::RecordCurrentTime, None)
    );
    clock.advance(Duration::from_millis(200));
    clock.wall.set(Some(SECOND_WALL_TIME));
    receive(&mut session, &empty_response(Sequence::new(0)), clock.now());
    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::Write, Some(FIRST_WALL_TIME))
    );
}

// catches a direct write that sends the system time instead of the clock's wall time
#[test]
fn direct_write_time_sync_writes_the_wall_time_of_the_clock() {
    let _bound = WallClockBound::new();
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let _rx = queue_time_sync(&mut session, TimeSyncProcedure::DirectWriteAbsTime);

    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::Write, Some(FIRST_WALL_TIME))
    );
}

/// An application that takes `delay` on the master's clock to handle a task's failure
struct SlowFailures<'a> {
    clock: &'a TestClock,
    delay: Duration,
}

impl ReadHandler for SlowFailures<'_> {}

impl MasterApplication for SlowFailures<'_> {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn on_task_fail(&mut self, _task_type: TaskType, _error: TaskError) {
        self.clock.advance(self.delay);
    }
}

// catches a read, or another automatic task, that fails and runs again a period or a retry delay
// after the time read before the application's callbacks rather than after them
#[test]
fn a_task_that_fails_runs_again_from_after_the_callbacks() {
    let period = Duration::from_secs(10);
    let retry = Duration::from_secs(1);
    let quiet = AssociationConfig::quiet().auto_tasks_retry_strategy(RetryStrategy::new(
        Period::saturating(retry),
        Period::saturating(retry),
    ));
    let disable_unsolicited = quiet.disable_unsol_classes(EventClasses::all());
    // the outstation still reports a restart
    let restarted: &[u8] = &[0xC0, 0x81, 0x80, 0x00];
    let cases = [
        ("a poll times out", quiet, period, None),
        (
            "DISABLE_UNSOLICITED times out",
            disable_unsolicited,
            retry,
            None,
        ),
        ("the restart bit stays set", quiet, retry, Some(restarted)),
    ];
    for (name, config, delay, response) in cases {
        named_case(name, || {
            let _bound = WallClockBound::new();
            let clock = TestClock::new();
            let app = SlowFailures {
                clock: &clock,
                delay: Duration::from_secs(5),
            };
            let mut master: Master<_, TestCompletions> = core_with(app, config);
            if delay == period {
                let (request, period) = class0_poll(period);
                master
                    .manage()
                    .add_poll(OUTSTATION, request, period, START.monotonic)
                    .unwrap();
                clock.advance(delay);
            }
            let mut session = master.begin_session(None);
            if response.is_some() {
                let mut unsolicited = unsol_null(Sequence::new(0), false);
                unsolicited[2] = 0x80;
                receive(&mut session, &unsolicited, clock.now());
                // its confirm
                send(&mut session, clock.now());
            }
            send(&mut session, clock.now());

            match response {
                Some(response) => receive(&mut session, response, clock.now()),
                None => {
                    clock.advance(RESPONSE_TIMEOUT);
                    let timed_out = clock.now();
                    assert_eq!(poll(&mut session, timed_out), due(timed_out));
                }
            }
            let told = clock.now().monotonic;
            assert_eq!(
                poll(&mut session, clock.now()),
                Polled::Wait(Some(told.saturating_add(delay)))
            );
        });
    }
}

// catches a failed time sync whose retry delay runs while its last response's confirm is written:
// on a link so slow that the delay is over by then, it would be retried at once each time, and
// never let a poll run
#[test]
fn a_failed_time_sync_is_retried_a_delay_after_its_confirm_is_written() {
    let _bound = WallClockBound::new();
    let clock = TestClock::with_wall_time(Some(Timestamp::new(0)));
    let retry = Duration::from_secs(1);
    let config = AssociationConfig::quiet()
        .auto_time_sync(Some(TimeSyncProcedure::DirectWriteAbsTime))
        .auto_tasks_retry_strategy(RetryStrategy::new(
            Period::saturating(retry),
            Period::saturating(retry),
        ));
    let mut master: Master<_, TestCompletions> = core_with(null(), config);
    let mut session = master.begin_session(None);
    let Ok(association) = session.associations().get_mut(OUTSTATION) else {
        panic!("no association");
    };
    association.on_need_time_observed();

    send(&mut session, clock.now());
    // FIR, FIN and CON, and the outstation still needs the time
    receive(&mut session, &[0xE0, 0x81, 0x10, 0x00], clock.now());
    assert_eq!(poll(&mut session, clock.now()), Polled::Transmit);
    clock.advance(Duration::from_secs(2));
    send(&mut session, clock.now());
    let confirmed = clock.now().monotonic;
    assert_eq!(
        poll(&mut session, clock.now()),
        Polled::Wait(Some(confirmed.saturating_add(retry)))
    );
}

// catches a time sync that fails to start, and arms its retry from the time read before the
// application's callbacks rather than after them, and a scheduler that goes on to the retry in the
// same poll as the failure
#[test]
fn a_time_sync_that_fails_to_start_retries_from_after_the_callbacks() {
    let _bound = WallClockBound::new();
    // without a wall time, the time sync fails to start
    let clock = TestClock::new();
    let app = SlowFailures {
        clock: &clock,
        delay: Duration::from_secs(5),
    };
    let retry = Duration::from_secs(1);
    let config = AssociationConfig::quiet()
        .auto_time_sync(Some(TimeSyncProcedure::Lan))
        .auto_tasks_retry_strategy(RetryStrategy::new(
            Period::saturating(retry),
            Period::saturating(retry),
        ));
    let mut master: Master<_, TestCompletions> = core_with(app, config);
    let mut session = master.begin_session(None);
    let Ok(association) = session.associations().get_mut(OUTSTATION) else {
        panic!("no association");
    };
    association.on_need_time_observed();

    // each attempt that fails leaves the rest to a poll after its callbacks
    let failed = clock.now();
    assert_eq!(poll(&mut session, failed), due(failed));
    let after_callbacks = MonotonicTime::from_elapsed(Duration::from_secs(5));
    assert_eq!(
        poll(&mut session, clock.now()),
        Polled::Wait(Some(after_callbacks.saturating_add(retry)))
    );
    clock.advance(retry);
    let failed = clock.now();
    assert_eq!(poll(&mut session, failed), due(failed));
    let after_callbacks = MonotonicTime::from_elapsed(Duration::from_secs(11));
    assert_eq!(
        poll(&mut session, clock.now()),
        Polled::Wait(Some(after_callbacks.saturating_add(retry)))
    );
}

// catches a scheduler that goes on to the next request in the poll where a time sync failed to
// start: the second would fail in the same poll
#[test]
fn a_user_time_sync_that_fails_to_start_leaves_the_next_to_another_poll() {
    let _bound = WallClockBound::new();
    // without a wall time, both fail to start
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let first = queue_time_sync(&mut session, TimeSyncProcedure::Lan);
    let second = queue_time_sync(&mut session, TimeSyncProcedure::Lan);
    let not_started = Err(TaskErrorDetail::SystemTimeNotAvailable.into());

    assert_eq!(poll(&mut session, START), due(START));
    assert_eq!(first.try_recv(), Ok(not_started));
    assert_eq!(second.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(poll(&mut session, START), due(START));
    assert_eq!(second.try_recv(), Ok(not_started));
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
}

/// Queue a read of `request`, returning the receiver of its outcome
fn queue_read<A: MasterApplication>(
    session: &mut Session<'_, A, TestCompletions>,
    request: ReadRequest,
) -> Receiver<Result<(), TaskError>> {
    let (promise, rx) = test_result();
    session
        .request(OUTSTATION, UserRequest::read(request, promise))
        .unwrap();
    rx
}

// catches a poll that fails a request it can't format and goes on to schedule in the same call
#[test]
fn a_request_that_cannot_be_formatted_ends_its_task_in_the_poll_that_starts_it() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None);
    // g0v0 names no attribute, so the request can't be formatted
    let rx = queue_read(
        &mut session,
        ReadRequest::new().add_all_objects(Variation::Group0(0)),
    );

    assert_eq!(poll(&mut session, START), due(START));
    let undefined = BadEncoding::UndefinedVariation(Variation::Group0(0));
    assert_eq!(rx.try_recv(), Ok(Err(undefined.into())));
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
}

// catches a response timeout that goes on to schedule in the poll that failed the task, at a time
// from before the failure's callbacks, or counts from the time the request was staged rather than
// written
#[test]
fn an_expired_response_deadline_fails_its_task_and_leaves_the_next_to_another_poll() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let rx = queue_read(
        &mut session,
        ReadRequest::new().add_classes(Classes::class0()),
    );
    let written = after(Duration::from_secs(1));
    let deadline = after(Duration::from_secs(1).saturating_add(RESPONSE_TIMEOUT));

    let Action::Transmit { tx, .. } = session.poll(START) else {
        panic!("nothing to transmit");
    };
    // offered at the start, and written later, in one frame
    tx.written(written);
    assert_eq!(
        poll(&mut session, written),
        Polled::Wait(Some(deadline.monotonic))
    );
    assert_eq!(poll(&mut session, deadline), due(deadline));
    assert_eq!(
        rx.try_recv(),
        Ok(Err(TaskErrorDetail::ResponseTimeout.into()))
    );
    assert_eq!(poll(&mut session, deadline), Polled::Wait(None));
}

/// An application whose first `begin_fragment` never returns, and that records whether the last
/// unsolicited response it was told of was a duplicate
struct StallsOnce {
    stall: bool,
    duplicate: Rc<Cell<Option<bool>>>,
}

impl ReadHandler for StallsOnce {
    async fn begin_fragment(&mut self, _read_type: ReadType, _header: ResponseHeader) {
        if mem::take(&mut self.stall) {
            core::future::pending::<()>().await;
        }
    }
}

impl MasterApplication for StallsOnce {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn on_unsolicited_response(&mut self, is_duplicate: bool, _seq: Sequence) {
        self.duplicate.set(Some(is_duplicate));
    }
}

// catches an unsolicited response remembered before it's delivered: the outstation's retry would
// be taken for a duplicate and never delivered. Also catches a dropped delivery that keeps the task
// in progress
#[test]
fn a_dropped_unsolicited_delivery_drops_the_task_and_is_delivered_again() {
    let _bound = WallClockBound::new();
    let duplicate = Rc::new(Cell::new(None));
    let mut master = core(StallsOnce {
        stall: true,
        duplicate: duplicate.clone(),
    });
    let mut session = master.begin_session(None);
    let rx = queue_read(
        &mut session,
        ReadRequest::new().add_classes(Classes::class0()),
    );
    send(&mut session, START);
    let fragment = null_unsolicited(0);
    {
        let frames = response_frames(OUTSTATION, &mut TransportSequence::default(), &fragment);
        let input = read_input(&mut session, START, &frames).unwrap();
        let fut = pin!(input.handle(START));
        assert!(poll_once(fut).is_pending());
    }

    assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
    receive(&mut session, &fragment, START);
    assert_eq!(duplicate.get(), Some(false));
}

/// An application whose read callbacks take `delay` on the master's clock, and end each fragment
/// with `action`
struct SlowReads<'a> {
    clock: &'a TestClock,
    delay: Duration,
    action: ReadAction,
}

impl ReadHandler for SlowReads<'_> {
    async fn end_fragment(&mut self, _read_type: ReadType, _header: ResponseHeader) -> ReadAction {
        self.clock.advance(self.delay);
        self.action
    }
}

impl MasterApplication for SlowReads<'_> {
    type RequestReader = NoReader;
    type FileReader = NoReader;
}

/// A core with one quiet association, whose application is `app`, and its `polls`, added at
/// [`START`]
fn core_with_polls<A: MasterApplication, P: IntoIterator<Item = (ReadRequest, Period)>>(
    app: A,
    polls: P,
) -> Master<A, TestCompletions> {
    let mut core = core(app);
    for (request, period) in polls {
        core.manage()
            .add_poll(OUTSTATION, request, period, START.monotonic)
            .unwrap();
    }
    core
}

/// A class 0 read every `period`
fn class0_poll(period: Duration) -> (ReadRequest, Period) {
    (
        ReadRequest::new().add_classes(Classes::class0()),
        Period::saturating(period),
    )
}

/// Run a ten-second class 0 poll whose read callbacks take five seconds, answering it with
/// `response`, and return what the master waits for once the poll has ended
fn after_a_poll_with_slow_reads(response: &[u8]) -> Polled {
    let clock = TestClock::new();
    let app = SlowReads {
        clock: &clock,
        delay: Duration::from_secs(5),
        action: ReadAction::Continue,
    };
    let period = Duration::from_secs(10);
    let mut master = core_with_polls(app, [class0_poll(period)]);
    let mut session = master.begin_session(None);

    assert_eq!(
        poll(&mut session, clock.now()),
        Polled::Wait(Some(after(period).monotonic))
    );
    clock.advance(period);
    send(&mut session, clock.now());
    receive(&mut session, response, clock.now());
    poll(&mut session, clock.now())
}

// catches a periodic poll whose next run counts from the time its response arrived, before its
// read callbacks, rather than from after them
#[test]
fn a_periodic_poll_runs_again_one_period_after_its_read_callbacks() {
    let _bound = WallClockBound::new();
    assert_eq!(
        after_a_poll_with_slow_reads(&empty_response(Sequence::new(0))),
        Polled::Wait(Some(after(Duration::from_secs(25)).monotonic))
    );
}

// catches a periodic poll that fails on the IIN2 bits of its response, after its read callbacks,
// whose next run counts from before them
#[test]
fn a_periodic_poll_rejected_by_iin2_runs_again_one_period_after_its_read_callbacks() {
    let _bound = WallClockBound::new();
    // IIN2.1, object unknown, and no objects
    assert_eq!(
        after_a_poll_with_slow_reads(&[0xC0, 0x81, 0x00, 0x02]),
        Polled::Wait(Some(after(Duration::from_secs(25)).monotonic))
    );
}

/// Run the automatic scan `config` starts once the outstation reports `iin1`, with a one-second
/// retry, whose read callbacks take five seconds and abort it on its response, which has `iin1`
/// and no CON. Returns the time the scan's retry is due at, as the master waits for it
fn retry_of_a_scan_aborted_by_slow_reads(config: AssociationConfig, iin1: Iin1) -> Polled {
    let clock = TestClock::new();
    let app = SlowReads {
        clock: &clock,
        delay: Duration::from_secs(5),
        action: ReadAction::Abort,
    };
    let retry = Period::saturating(Duration::from_secs(1));
    let config = config.auto_tasks_retry_strategy(RetryStrategy::new(retry, retry));
    let mut master: Master<_, TestCompletions> = core_with(app, config);
    let mut session = master.begin_session(None);
    let Ok(association) = session.associations().get_mut(OUTSTATION) else {
        panic!("no association");
    };
    association.process_iin(Iin::new(iin1, Iin2::default()));

    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::Read, None)
    );
    // FIR and FIN, without CON
    receive(&mut session, &[0xC0, 0x81, iin1.value, 0x00], clock.now());
    poll(&mut session, clock.now())
}

// catches a startup integrity scan its read handler aborts, on a response without CON, whose retry
// counts from the time its response arrived, before its read callbacks, rather than from after
// them
#[test]
fn an_integrity_scan_aborted_by_its_handler_retries_from_after_its_read_callbacks() {
    let _bound = WallClockBound::new();
    let config = AssociationConfig::quiet().startup_integrity_classes(Classes::class0());
    assert_eq!(
        retry_of_a_scan_aborted_by_slow_reads(config, Iin1::default()),
        Polled::Wait(Some(after(Duration::from_secs(6)).monotonic))
    );
}

// catches an automatic event scan its read handler aborts, on a response without CON, whose retry
// counts from the time its response arrived, before its read callbacks, rather than from after
// them
#[test]
fn an_event_scan_aborted_by_its_handler_retries_from_after_its_read_callbacks() {
    let _bound = WallClockBound::new();
    let classes = EventClasses::new(true, false, false);
    let config = AssociationConfig::quiet().event_scan_on_events_available(classes);
    // the response reports class 1 events still available, so the scan retries
    assert_eq!(
        retry_of_a_scan_aborted_by_slow_reads(config, Iin1::CLASS_1_EVENTS),
        Polled::Wait(Some(after(Duration::from_secs(6)).monotonic))
    );
}

/// An application whose `on_task_success` takes `delay` on the master's clock
struct SlowSuccess<'a> {
    clock: &'a TestClock,
    delay: Duration,
}

impl ReadHandler for SlowSuccess<'_> {}

impl MasterApplication for SlowSuccess<'_> {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn on_task_success(&mut self, _task_type: TaskType, _fc: FunctionCode, _seq: Sequence) {
        self.clock.advance(self.delay);
    }
}

// catches a periodic poll whose response it confirms, and whose next run counts from the confirm's
// write rather than from after the callback that reports its success
#[test]
fn a_confirmed_periodic_poll_runs_again_one_period_after_its_callbacks() {
    let _bound = WallClockBound::new();
    let clock = TestClock::new();
    let app = SlowSuccess {
        clock: &clock,
        delay: Duration::from_secs(5),
    };
    let period = Duration::from_secs(10);
    let mut master = core_with_polls(app, [class0_poll(period)]);
    let mut session = master.begin_session(None);

    clock.advance(period);
    send(&mut session, clock.now());
    // FIR, FIN and CON
    receive(&mut session, &[0xE0, 0x81, 0x00, 0x00], clock.now());
    send(&mut session, clock.now());
    let reported = clock.now();
    assert_eq!(
        poll(&mut session, reported),
        Polled::Wait(Some(reported.monotonic.saturating_add(period)))
    );
}

/// A read with more object headers than the smallest transmit buffer holds
fn too_large_to_format() -> ReadRequest {
    (0..100).fold(ReadRequest::new(), |request, _| {
        request.add_all_objects(Variation::Group30Var1)
    })
}

/// The start or failure of a task, as the application is told
#[derive(Debug, PartialEq)]
enum TaskEvent {
    Start(TaskType, FunctionCode, Sequence),
    Fail(TaskType, TaskError),
}

/// An application that records the starts and failures of its tasks
struct TaskEvents<'a> {
    events: &'a Cell<Vec<TaskEvent>>,
}

impl TaskEvents<'_> {
    fn push(&self, event: TaskEvent) {
        let mut events = self.events.take();
        events.push(event);
        self.events.set(events);
    }
}

impl ReadHandler for TaskEvents<'_> {}

impl MasterApplication for TaskEvents<'_> {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn on_task_start(&mut self, task_type: TaskType, function: FunctionCode, seq: Sequence) {
        self.push(TaskEvent::Start(task_type, function, seq));
    }

    fn on_task_fail(&mut self, task_type: TaskType, error: TaskError) {
        self.push(TaskEvent::Fail(task_type, error));
    }
}

// catches a poll whose request can't be formatted that runs again, after a period or on demand:
// it would fail each time, and one that fails without telling the application that the task it
// started ended
#[test]
fn a_periodic_poll_that_cannot_be_formatted_never_runs_again() {
    let _bound = WallClockBound::new();
    let failed = after(Duration::from_secs(1));
    let period = Duration::from_secs(10);
    let events = Cell::new(Vec::new());
    let mut master = core(TaskEvents { events: &events });
    let mut session = master.begin_session(None);
    let unformattable = session
        .manage()
        .add_poll(
            OUTSTATION,
            too_large_to_format(),
            Period::from_secs(1),
            START.monotonic,
        )
        .unwrap();
    let (request, other_period) = class0_poll(period);
    session
        .manage()
        .add_poll(OUTSTATION, request, other_period, START.monotonic)
        .unwrap();

    assert_eq!(poll(&mut session, failed), due(failed));
    assert_eq!(
        events.take(),
        [
            TaskEvent::Start(TaskType::PeriodicPoll, FunctionCode::Read, Sequence::new(0)),
            TaskEvent::Fail(TaskType::PeriodicPoll, TaskErrorDetail::WriteError.into()),
        ]
    );
    session.manage().demand_poll(unformattable).unwrap();
    assert_eq!(
        poll(&mut session, failed),
        Polled::Wait(Some(after(period).monotonic))
    );
    // the other poll still runs, with the sequence the failed poll didn't take
    send(&mut session, after(period));
    receive(
        &mut session,
        &empty_response(Sequence::new(0)),
        after(period),
    );
    assert_eq!(
        poll(&mut session, after(period)),
        Polled::Wait(Some(after(Duration::from_secs(20)).monotonic))
    );
}

// catches a scheduler that leaves an association whose time sync failed to start at the front of
// the line: two whose time syncs keep failing, each due again by the time the other's failure is
// reported, would take every turn
#[test]
fn associations_whose_time_syncs_fail_to_start_take_turns_with_the_others() {
    let _bound = WallClockBound::new();
    // without a wall time, the time syncs fail to start
    let clock = TestClock::new();
    let app = || SlowFailures {
        clock: &clock,
        delay: Duration::from_secs(5),
    };
    let retry = Duration::from_secs(1);
    let time_sync = AssociationConfig::quiet()
        .auto_time_sync(Some(TimeSyncProcedure::Lan))
        .auto_tasks_retry_strategy(RetryStrategy::new(
            Period::saturating(retry),
            Period::saturating(retry),
        ));
    let mut master: Master<_, TestCompletions> = stream_master(&master_config());
    let mut session = master.begin_session(None);
    for address in [1, 2] {
        let address = EndpointAddress::raw(address);
        session
            .manage()
            .add_association(address, PhysAddr::NONE, time_sync, app(), START.monotonic)
            .unwrap();
        session
            .associations()
            .get_mut(address)
            .ok()
            .unwrap()
            .on_need_time_observed();
    }
    let polled = EndpointAddress::raw(3);
    session
        .manage()
        .add_association(
            polled,
            PhysAddr::NONE,
            AssociationConfig::quiet(),
            app(),
            START.monotonic,
        )
        .unwrap();
    let (request, period) = class0_poll(retry);
    session
        .manage()
        .add_poll(polled, request, period, START.monotonic)
        .unwrap();

    for _ in 0..2 {
        let failed = clock.now();
        assert_eq!(poll(&mut session, failed), due(failed));
    }
    // the third association's poll, due since the first second
    assert_eq!(poll(&mut session, clock.now()), Polled::Transmit);
}

/// An application whose clock takes `delay` on the master's clock to report that it has no time
struct SlowWithoutTime<'a> {
    clock: &'a TestClock,
    delay: Duration,
}

impl ReadHandler for SlowWithoutTime<'_> {}

impl MasterApplication for SlowWithoutTime<'_> {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn current_time(&self, clock_time: Option<Timestamp>) -> Option<Timestamp> {
        if clock_time.is_none() {
            self.clock.advance(self.delay);
        }
        clock_time
    }
}

// catches an automatic non-LAN time sync that fails on its delay measurement, when the
// application's clock is slow to report it has no time, and arms its retry from before that
#[test]
fn an_automatic_time_sync_that_fails_on_a_response_retries_from_after_the_callbacks() {
    let _bound = WallClockBound::new();
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let app = SlowWithoutTime {
        clock: &clock,
        delay: Duration::from_secs(5),
    };
    let retry = Duration::from_secs(1);
    let config = AssociationConfig::quiet()
        .auto_time_sync(Some(TimeSyncProcedure::NonLan))
        .auto_tasks_retry_strategy(RetryStrategy::new(
            Period::saturating(retry),
            Period::saturating(retry),
        ));
    let mut master: Master<_, TestCompletions> = core_with(app, config);
    let mut session = master.begin_session(None);
    let Ok(association) = session.associations().get_mut(OUTSTATION) else {
        panic!("no association");
    };
    association.on_need_time_observed();

    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::DelayMeasure, None)
    );
    clock.wall.set(None);
    receive(
        &mut session,
        &delay_measure_response(Sequence::new(0), 0),
        clock.now(),
    );
    let after_callbacks = MonotonicTime::from_elapsed(Duration::from_secs(5));
    assert_eq!(
        poll(&mut session, clock.now()),
        Polled::Wait(Some(after_callbacks.saturating_add(retry)))
    );
}

/// What happened, in order: the application's task and read callbacks, and the requesters being
/// told how their requests ended
#[derive(Copy, Clone, Debug, PartialEq)]
enum Event {
    Start(TaskType),
    /// the end of a read's fragment
    Fragment,
    Success(TaskType),
    /// the application was told the task failed with this error
    Fail(TaskType, TaskErrorDetail),
    /// the requester with this name was told whether its request succeeded
    Completed(&'static str, bool),
    /// the requester with this name was told its request failed with this error
    Failed(&'static str, TaskErrorDetail),
    /// the file reader or directory requester with this name was told its read failed with this
    /// error
    Aborted(&'static str, FileError),
    /// the requester of the read with this id was told how it ended
    ReadDone(usize, Result<(), TaskError>),
}

/// The events of a core and its requesters, shared between them
#[derive(Clone, Default)]
struct Log(Rc<Cell<Vec<Event>>>);

impl Log {
    fn push(&self, event: Event) {
        let mut events = self.0.take();
        events.push(event);
        self.0.set(events);
    }

    /// The events since the last take
    fn take(&self) -> Vec<Event> {
        self.0.take()
    }

    /// A sink that records whether the request of the requester with `name` succeeded
    fn sink<T: 'static, E: 'static>(&self, name: &'static str) -> TestSink<Result<T, E>> {
        let log = self.clone();
        TestSink::new(move |result: Result<T, E>| log.push(Event::Completed(name, result.is_ok())))
    }

    /// A sink that records whether the request of the requester with `name` succeeded, or the
    /// error it failed with
    fn task_sink<T: 'static>(&self, name: &'static str) -> TestSink<Result<T, TaskError>> {
        let log = self.clone();
        TestSink::new(move |result: Result<T, TaskError>| {
            log.push(match result {
                Ok(_) => Event::Completed(name, true),
                Err(err) => Event::Failed(name, err.0),
            })
        })
    }

    /// A sink that records how the read of the requester with `id` ended
    fn read_done(&self, id: usize) -> TestSink<Result<(), TaskError>> {
        let log = self.clone();
        TestSink::new(move |result| log.push(Event::ReadDone(id, result)))
    }

    /// A file reader that records how the read of the reader with `name` ended
    fn reader(&self, name: &'static str) -> Box<LoggedReader> {
        Box::new(LoggedReader(self.clone(), name))
    }

    /// A sink that records how the directory read of the requester with `name` ended
    fn directory_sink(&self, name: &'static str) -> TestSink<DirectoryResult> {
        let log = self.clone();
        TestSink::new(move |result: DirectoryResult| {
            log.push(match result {
                Ok(_) => Event::Completed(name, true),
                Err(err) => Event::Aborted(name, err),
            })
        })
    }
}

/// A file reader that records how its read ended
struct LoggedReader(Log, &'static str);

impl FileReader for LoggedReader {
    fn opened(&mut self, _size: u32) -> FileAction {
        FileAction::Continue
    }

    async fn block_received(&mut self, _block_num: u32, _data: &[u8]) -> FileAction {
        FileAction::Continue
    }

    fn aborted(&mut self, err: FileError) {
        self.0.push(Event::Aborted(self.1, err));
    }

    fn completed(&mut self) {
        self.0.push(Event::Completed(self.1, true));
    }
}

/// An application that records its task callbacks and the end of each read fragment, with file
/// readers of type `F`
struct Logged<F = NoReader>(Log, PhantomData<F>);

impl<F> ReadHandler for Logged<F> {
    async fn end_fragment(&mut self, _read_type: ReadType, _header: ResponseHeader) -> ReadAction {
        self.0.push(Event::Fragment);
        ReadAction::Continue
    }
}

impl<F: FileReader> MasterApplication for Logged<F> {
    type RequestReader = NoReader;
    type FileReader = F;

    fn on_task_start(&mut self, task_type: TaskType, _fc: FunctionCode, _seq: Sequence) {
        self.0.push(Event::Start(task_type));
    }

    fn on_task_success(&mut self, task_type: TaskType, _fc: FunctionCode, _seq: Sequence) {
        self.0.push(Event::Success(task_type));
    }

    fn on_task_fail(&mut self, task_type: TaskType, error: TaskError) {
        self.0.push(Event::Fail(task_type, error.0));
    }
}

/// A core with one association with `config`, whose application and requesters record to `log`
fn logged_core(log: &Log, config: AssociationConfig) -> Master<Logged, TestCompletions> {
    core_with(Logged(log.clone(), PhantomData), config)
}

/// Queue a class 0 read whose requester is `name`
fn queue_logged_read(
    session: &mut Session<'_, Logged, TestCompletions>,
    log: &Log,
    name: &'static str,
) {
    session
        .request(OUTSTATION, UserRequest::read(class0(), log.sink(name)))
        .unwrap();
}

// catches a read whose requester is told before the read's callbacks run, before the confirm its
// last fragment asks for is written, or after its success is reported
#[test]
fn a_read_completes_once_its_confirm_is_written_and_before_its_success_is_reported() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None);
    queue_logged_read(&mut session, &log, "read");

    send(&mut session, START);
    // FIR, FIN and CON
    receive(&mut session, &[0xE0, 0x81, 0x00, 0x00], START);
    assert_eq!(
        log.take(),
        [Event::Start(TaskType::UserRead), Event::Fragment]
    );
    let Action::Transmit { tx: confirm, .. } = session.poll(START) else {
        panic!("no confirm to transmit");
    };
    // offered, but not yet written
    assert_eq!(log.take(), []);
    confirm.written(START);
    assert_eq!(
        log.take(),
        [
            Event::Completed("read", true),
            Event::Success(TaskType::UserRead)
        ]
    );
}

// catches a read whose requester is told of its failure after the application, or not at all
#[test]
fn a_read_that_times_out_completes_before_its_failure_is_reported() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None);
    queue_logged_read(&mut session, &log, "read");

    send(&mut session, START);
    let deadline = after(RESPONSE_TIMEOUT);
    assert_eq!(poll(&mut session, deadline), due(deadline));
    assert_eq!(
        log.take(),
        [
            Event::Start(TaskType::UserRead),
            Event::Completed("read", false),
            Event::Fail(TaskType::UserRead, TaskErrorDetail::ResponseTimeout)
        ]
    );
}

// catches a task answered by one response whose requester is told after its success is reported
#[test]
fn a_restart_completes_before_its_success_is_reported() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None);
    session
        .request(OUTSTATION, UserRequest::cold_restart(log.sink("restart")))
        .unwrap();

    send(&mut session, START);
    receive(
        &mut session,
        &delay_measure_response(Sequence::new(0), 100),
        START,
    );
    assert_eq!(
        log.take(),
        [
            Event::Start(TaskType::Restart),
            Event::Completed("restart", true),
            Event::Success(TaskType::Restart)
        ]
    );
}

// catches a task answered by one response whose requester is told of its failure after the
// application, or not at all
#[test]
fn a_restart_that_times_out_completes_before_its_failure_is_reported() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None);
    session
        .request(OUTSTATION, UserRequest::cold_restart(log.sink("restart")))
        .unwrap();

    send(&mut session, START);
    let deadline = after(RESPONSE_TIMEOUT);
    assert_eq!(poll(&mut session, deadline), due(deadline));
    assert_eq!(
        log.take(),
        [
            Event::Start(TaskType::Restart),
            Event::Completed("restart", false),
            Event::Fail(TaskType::Restart, TaskErrorDetail::ResponseTimeout)
        ]
    );
}

// catches a task whose response asks for a confirm that isn't reported until the confirm is
// written, is reported again then, or whose requester is told after its application
#[test]
fn a_restart_whose_response_asks_for_a_confirm_is_reported_before_the_confirm() {
    let rejected = Iin::new(Iin1::default(), Iin2::PARAMETER_ERROR);
    let done = with_con(delay_measure_response(Sequence::new(0), 100));
    let error = TaskErrorDetail::RejectedByIin2(rejected);
    let restart = TaskType::Restart;
    let cases: [(&str, &[u8], [Event; 3]); 2] = [
        (
            "done",
            &done,
            [
                Event::Start(restart),
                Event::Completed("restart", true),
                Event::Success(restart),
            ],
        ),
        (
            "rejected",
            &[0xE0, 0x81, 0x00, 0x04],
            [
                Event::Start(restart),
                Event::Completed("restart", false),
                Event::Fail(restart, error),
            ],
        ),
    ];
    for (name, response, events) in cases {
        named_case(name, || {
            let _bound = WallClockBound::new();
            let log = Log::default();
            let mut master = logged_core(&log, AssociationConfig::quiet());
            let mut session = master.begin_session(None);
            session
                .request(OUTSTATION, UserRequest::cold_restart(log.sink("restart")))
                .unwrap();
            send(&mut session, START);
            receive(&mut session, response, START);
            assert_eq!(log.take(), events);

            // the confirm
            send(&mut session, START);
            assert_eq!(log.take(), []);
        });
    }
}

// catches a time sync whose requester is told after its success is reported
#[test]
fn a_user_time_sync_completes_before_its_success_is_reported() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None);
    let procedure = TimeSyncProcedure::DirectWriteAbsTime;
    session
        .request(
            OUTSTATION,
            UserRequest::synchronize_time(procedure, log.sink("time")),
        )
        .unwrap();
    let now = Now {
        wall: Some(FIRST_WALL_TIME),
        ..START
    };

    send(&mut session, now);
    receive(&mut session, &empty_response(Sequence::new(0)), now);
    assert_eq!(
        log.take(),
        [
            Event::Start(TaskType::TimeSync),
            Event::Completed("time", true),
            Event::Success(TaskType::TimeSync)
        ]
    );
}

// catches a user's time sync that fails to start and is reported to the application as a task, or
// whose requester isn't told
#[test]
fn a_user_time_sync_that_fails_to_start_completes_without_task_callbacks() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None);
    session
        .request(
            OUTSTATION,
            UserRequest::synchronize_time(TimeSyncProcedure::Lan, log.sink("time")),
        )
        .unwrap();

    // without a wall time, it fails to start
    assert_eq!(poll(&mut session, START), due(START));
    assert_eq!(log.take(), [Event::Completed("time", false)]);
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
    assert_eq!(log.take(), []);
}

// catches a command without acknowledgement whose requester is told before it's written, or
// after its success is reported
#[test]
fn a_command_without_acknowledgement_completes_once_written_before_its_success_is_reported() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None);
    let headers = CommandBuilder::single_header_u16(Group12Var1::from_op_type(OpType::LatchOn), 3);
    session
        .request(
            OUTSTATION,
            UserRequest::operate_no_ack(headers, log.sink("command")),
        )
        .unwrap();

    assert_eq!(poll(&mut session, START), Polled::Transmit);
    assert_eq!(log.take(), [Event::Start(TaskType::Command)]);
    send(&mut session, START);
    assert_eq!(
        log.take(),
        [
            Event::Completed("command", true),
            Event::Success(TaskType::Command)
        ]
    );
}

// catches a link status request reported to the application as a task, or whose requester is
// told before its answer arrives
#[test]
fn a_link_status_request_completes_on_its_answer_without_task_callbacks() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None);
    session
        .request(OUTSTATION, UserRequest::check_link_status(log.sink("link")))
        .unwrap();

    send(&mut session, START);
    assert_eq!(log.take(), []);
    receive_frames(&mut session, &link_status_from(OUTSTATION), START);
    assert_eq!(log.take(), [Event::Completed("link", true)]);
}

// catches a directory read that tells its requester only once the file is closed, or after its
// success is reported
#[test]
fn a_directory_read_completes_with_its_last_block_before_the_file_is_closed() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None);
    let config = FileReadConfig::default();
    let done = log.sink("directory");
    session
        .request(
            OUTSTATION,
            UserRequest::read_directory("dir".to_string(), config, None, done),
        )
        .unwrap();

    send(&mut session, START);
    receive(&mut session, &open_response(0), START);
    send(&mut session, START);
    receive(&mut session, &last_block_response(1), START);
    // the block isn't a valid listing: the requester is told so, while the transfer succeeds
    assert_eq!(
        log.take(),
        [
            Event::Start(TaskType::FileRead),
            Event::Completed("directory", false)
        ]
    );
    send(&mut session, START);
    receive(&mut session, &open_response(2), START);
    assert_eq!(log.take(), [Event::Success(TaskType::FileRead)]);
}

/// A class 0 read
fn class0() -> ReadRequest {
    ReadRequest::new().add_classes(Classes::class0())
}

// catches a request refused when it's queued that is reported to the application as a task, not
// reported to its requester at once, or refused for another reason than the first of: no such
// association, a full queue. And a link status check refused for an association that was removed
// whose call returns success, though its requester is told why it was refused
#[test]
fn a_request_refused_when_queued_completes_at_once_without_task_callbacks() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let config = AssociationConfig::quiet().max_queued_user_requests(NonZeroU16::MIN);
    let mut master = logged_core(&log, config);
    let mut session = master.begin_session(None);
    let unknown = EndpointAddress::raw(2048);

    assert_eq!(
        session.request(
            OUTSTATION,
            UserRequest::read(class0(), log.task_sink("queued"))
        ),
        Ok(())
    );
    assert_eq!(log.take(), []);
    assert_eq!(
        session.request(
            OUTSTATION,
            UserRequest::read(class0(), log.task_sink("full"))
        ),
        Err(TaskErrorDetail::TooManyRequests.into())
    );
    assert_eq!(
        log.take(),
        [Event::Failed("full", TaskErrorDetail::TooManyRequests)]
    );
    assert_eq!(
        session.request(
            unknown,
            UserRequest::read(class0(), log.task_sink("unknown"))
        ),
        Err(TaskErrorDetail::NoSuchAssociation(unknown).into())
    );
    assert_eq!(
        log.take(),
        [Event::Failed(
            "unknown",
            TaskErrorDetail::NoSuchAssociation(unknown)
        )]
    );

    let removed = TaskErrorDetail::NoSuchAssociation(OUTSTATION);
    drop(session.manage().remove_association(OUTSTATION));
    assert_eq!(log.take(), [Event::Failed("queued", removed)]);
    assert_eq!(
        session.request(
            OUTSTATION,
            UserRequest::check_link_status(log.task_sink("removed"))
        ),
        Err(removed.into())
    );
    assert_eq!(log.take(), [Event::Failed("removed", removed)]);
}

// catches a file or directory read whose reader is built only once the read is queued: refused,
// the reader would be dropped untold, or told that the master shut down instead of why the read
// was refused
#[test]
fn a_file_read_refused_when_queued_tells_its_reader_once_why() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let app: Logged<LoggedReader> = Logged(log.clone(), PhantomData);
    let mut master: Master<_, TestCompletions> = core_with(app, AssociationConfig::quiet());
    let mut session = master.begin_session(None);
    let unknown = EndpointAddress::raw(2048);
    let config = FileReadConfig::default();
    let dir_config = FileReadConfig::default();

    assert_eq!(
        session.request(
            unknown,
            UserRequest::read_file("f".to_string(), config, None, log.reader("file"))
        ),
        Err(TaskErrorDetail::NoSuchAssociation(unknown).into())
    );
    let done = log.directory_sink("dir");
    assert_eq!(
        session.request(
            unknown,
            UserRequest::read_directory("d".to_string(), dir_config, None, done)
        ),
        Err(TaskErrorDetail::NoSuchAssociation(unknown).into())
    );
    let err = FileError::from(TaskErrorDetail::NoSuchAssociation(unknown));
    assert_eq!(
        log.take(),
        [Event::Aborted("file", err), Event::Aborted("dir", err)]
    );
}

// catches a session end that leaves the task in progress or the queued requests unreported, fails
// them out of order or for another reason, reports the queued ones to the application as tasks,
// or doesn't carry the polls over to the next session: their deadlines, and a demand made while a
// user read ran
#[test]
fn ending_a_session_fails_its_requests_in_order_and_keeps_the_polls_for_the_next() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None);
    let (request, period) = class0_poll(Duration::from_secs(10));
    session
        .manage()
        .add_poll(OUTSTATION, request, period, START.monotonic)
        .unwrap();
    let (request, period) = class0_poll(Duration::from_secs(100));
    let demanded = session
        .manage()
        .add_poll(OUTSTATION, request, period, START.monotonic)
        .unwrap();
    for name in ["active", "first", "second"] {
        session
            .request(OUTSTATION, UserRequest::read(class0(), log.task_sink(name)))
            .unwrap();
    }
    send(&mut session, START);
    assert_eq!(log.take(), [Event::Start(TaskType::UserRead)]);
    session.manage().demand_poll(demanded).unwrap();

    let master = session.end(EndReason::Disabled);
    assert_eq!(
        log.take(),
        [
            Event::Failed("active", TaskErrorDetail::Disabled),
            Event::Fail(TaskType::UserRead, TaskErrorDetail::Disabled),
            Event::Failed("first", TaskErrorDetail::Disabled),
            Event::Failed("second", TaskErrorDetail::Disabled),
        ]
    );

    let resumed = after(Duration::from_secs(3));
    let mut session = master.begin_session(None);
    // the demanded poll runs at once
    send(&mut session, resumed);
    receive(&mut session, &empty_response(Sequence::new(1)), resumed);
    // the other poll is still due one period after it was added
    assert_eq!(
        poll(&mut session, resumed),
        Polled::Wait(Some(after(Duration::from_secs(10)).monotonic))
    );
}

// catches a session end, or drop, that fails the queued requests in another order than the one
// documented: the task in progress first, then each association's queued requests in the order of
// their addresses, first in first out within each, whatever kind they are. Requests are queued in
// another order than their associations' addresses, and the line the associations take turns in
// isn't in address order either, so an end that fails them in the order they were queued, in the
// order of the line, in reverse, or one kind after the other, shows
#[test]
fn ending_a_session_fails_the_running_task_then_each_associations_queue_in_address_order() {
    let _bound = WallClockBound::new();
    let higher = EndpointAddress::raw(2048);
    for (end, err) in [
        (Some(EndReason::Disabled), TaskErrorDetail::Disabled),
        (None, TaskErrorDetail::Shutdown),
    ] {
        let log = Log::default();
        let mut master = logged_core(&log, AssociationConfig::quiet());
        let mut session = master.begin_session(None);
        let app = Logged(log.clone(), PhantomData);
        let config = AssociationConfig::quiet();
        session
            .manage()
            .add_association(higher, PhysAddr::NONE, config, app, START.monotonic)
            .unwrap();
        // started, it sends its association to the back of the line, behind the higher address
        session
            .request(OUTSTATION, UserRequest::read(class0(), log.read_done(0)))
            .unwrap();
        send(&mut session, START);
        session
            .request(higher, UserRequest::check_link_status(log.read_done(1)))
            .unwrap();
        session
            .request(OUTSTATION, UserRequest::read(class0(), log.read_done(2)))
            .unwrap();
        session
            .request(higher, UserRequest::read(class0(), log.read_done(3)))
            .unwrap();
        session
            .request(OUTSTATION, UserRequest::check_link_status(log.read_done(4)))
            .unwrap();
        session
            .request(OUTSTATION, UserRequest::read(class0(), log.read_done(5)))
            .unwrap();
        log.take();

        match end {
            Some(reason) => drop(session.end(reason)),
            None => drop(session),
        }
        let told: Vec<_> = log
            .take()
            .into_iter()
            .filter(|event| matches!(event, Event::ReadDone(..)))
            .collect();
        let failed = |id| Event::ReadDone(id, Err(TaskError(err)));
        // the read in progress, then the lower address's queue, then the higher's
        assert_eq!(told, [0, 2, 4, 5, 1, 3].map(failed), "ended: {end:?}");
    }
}

// catches a session that starts the timers again when it begins: the keep-alive would wait a full
// period from the new session instead of keeping its deadline
#[test]
fn a_new_session_keeps_the_keep_alive_deadline() {
    let _bound = WallClockBound::new();
    let period = Period::from_secs(10);
    let config = AssociationConfig::quiet().keep_alive(Some(period));
    let mut master = core_with::<_, TestCompletions>(null(), config);
    let session = master.begin_session(None);

    let master = session.end(EndReason::Disabled);
    let resumed = after(Duration::from_secs(3));
    let mut session = master.begin_session(None);
    assert_eq!(
        poll(&mut session, resumed),
        Polled::Wait(Some(after(Duration::from_secs(10)).monotonic))
    );
}

/// A master with a quiet association whose application, requesters and file readers record to
/// `log`
fn logged_reader_core(log: &Log) -> Master<Logged<LoggedReader>, TestCompletions> {
    core_with(Logged(log.clone(), PhantomData), AssociationConfig::quiet())
}

// catches a dropped session that leaves its work for the next session, which would fail it for
// `NoConnection`, or reports it to no one: the requester of the task in progress would see its sink
// dropped, the application wouldn't hear that the task it started ended, would hear twice, or of
// another reason than the shutdown its requesters get, the
// queued requests would fail out of order, and a file read's reader would never be told how it
// ended, or would be told twice. With a read in progress, and with a file read in progress
#[test]
fn dropping_a_session_fails_its_work_as_shut_down() {
    let _bound = WallClockBound::new();
    let shutdown = TaskErrorDetail::Shutdown;
    let file_shutdown = FileError::from(shutdown);
    for file_first in [false, true] {
        let log = Log::default();
        let mut master = logged_reader_core(&log);
        {
            let mut session = master.begin_session(None);
            let config = FileReadConfig::default();
            let reader = log.reader("file");
            if !file_first {
                session
                    .request(
                        OUTSTATION,
                        UserRequest::read(class0(), log.task_sink("read")),
                    )
                    .unwrap();
            }
            session
                .request(
                    OUTSTATION,
                    UserRequest::read_file("f".to_string(), config, None, reader),
                )
                .unwrap();
            session
                .request(
                    OUTSTATION,
                    UserRequest::read(class0(), log.task_sink("queued")),
                )
                .unwrap();
            send(&mut session, START);
            log.take();
        }
        let expected = if file_first {
            vec![
                Event::Aborted("file", file_shutdown),
                Event::Fail(TaskType::FileRead, shutdown),
                Event::Failed("queued", shutdown),
            ]
        } else {
            vec![
                Event::Failed("read", shutdown),
                Event::Fail(TaskType::UserRead, shutdown),
                Event::Aborted("file", file_shutdown),
                Event::Failed("queued", shutdown),
            ]
        };
        assert_eq!(log.take(), expected, "file first: {file_first}");

        let mut session = master.begin_session(None);
        assert_eq!(poll(&mut session, START), Polled::Wait(None));
        assert_eq!(log.take(), [], "file first: {file_first}");
    }
}

// The property below checks how an association admits, refuses, runs and ends the user requests it
// queues, against a model of the requests queued, oldest first, and the one running. With a
// capacity of 1 to 5, an association queues at most that many requests; the one running has left
// the queue, so starting a request frees its slot. The next request is refused at once with
// `TooManyRequests`: its requester is told before the call returns, and the application isn't told.
// Requests start in the order they were queued, one at a time, each sent with the association's
// next sequence number, and the one running completes on its answer. A session that ends, or is
// dropped, fails the running request and then every queued one, in order, with the error its
// reason gives, and the next session begins with an empty queue. Each step checks every requester
// told and every application callback, so each requester is told exactly once.
//
// It catches a queue sized other than as configured (one more or less, or rounded up to a power of
// two, which a capacity of 3 or 5 shows), a refusal that doesn't tell its requester, requests
// started out of order, a session end that leaves a queued request untold or for the next session,
// fails one with another error, or drops a request offered but unwritten, and
// a request sent with another sequence number.
//
// Its limits: 64 cases, of 1 to 6 sessions. A session is 1 to 16 generated steps (bursts of 1 to 7
// reads, polls that start the oldest queued read, answers to the running one) or, in a quarter of
// them, a fixed session that refills a full queue and completes everything in it. Each ends by a
// drop or `Session::end` for a lost connection, disabling, shutdown, a link fault or, with `std`,
// an I/O fault. There is one quiet association and requests are class 0 reads. Time stands still
// at `START`, so no response times out (the `task_model` properties cover that). A request starts
// and is written whole in one step, except one started by a session's last step, which the end
// finds offered and unwritten, its sequence number taken; a partly written request is the case of
// `a_session_that_ends_mid_request_fails_it_and_the_next_session_starts_over`. The requesters'
// completions and the application's callbacks are compared as two sequences, each in order, but
// not how the two interleave, which no rule requires; the examples above pin it. Capacities beyond
// a byte and the limit being per association are the examples after the property.

/// What happens in a session of the queue property
#[derive(Copy, Clone, Debug)]
enum QueueStep {
    /// The user requests this many class 0 reads, one after another
    Burst(usize),
    /// The core is polled: it starts the oldest queued read if none is running
    Poll,
    /// The outstation answers the running read, if one is running
    Answer,
}

/// A session of the queue property
#[derive(Clone, Debug)]
struct QueueSession {
    steps: Vec<QueueStep>,
    /// why it ends, or `None` if it's dropped
    end: Option<EndReason>,
    /// the error its unfinished requests fail with
    err: TaskErrorDetail,
}

/// Check what was logged since the last check: what the requesters were told, in order, and the
/// application's callbacks, in order
fn check_events(log: &Log, told: &[Event], callbacks: &[Event]) -> Result<(), TestCaseError> {
    let (actual_told, actual_callbacks): (Vec<_>, Vec<_>) = log
        .take()
        .into_iter()
        .partition(|event| matches!(event, Event::ReadDone(..)));
    prop_assert_eq!(actual_told, told);
    prop_assert_eq!(actual_callbacks, callbacks);
    Ok(())
}

/// Run `sessions` one after another on an association whose queue holds `capacity` requests
fn run_queue_case(capacity: NonZeroU16, sessions: &[QueueSession]) -> Result<(), TestCaseError> {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let config = AssociationConfig::quiet().max_queued_user_requests(capacity);
    let mut master = logged_core(&log, config);
    let capacity = usize::from(capacity.get());
    let mut ids = 0usize..;
    let mut seq = Sequence::default();

    for QueueSession { steps, end, err } in sessions {
        let mut session = master.begin_session(None);
        // nothing is left from the session before
        prop_assert_eq!(poll(&mut session, START), Polled::Wait(None));
        check_events(&log, &[], &[])?;
        let mut queued = VecDeque::new();
        // the running read's requester and sequence number
        let mut running = None;

        for (index, step) in steps.iter().enumerate() {
            match *step {
                QueueStep::Burst(count) => {
                    for id in ids.by_ref().take(count) {
                        let expected = if queued.len() < capacity {
                            queued.push_back(id);
                            Ok(())
                        } else {
                            Err(TaskErrorDetail::TooManyRequests.into())
                        };
                        let result = session
                            .request(OUTSTATION, UserRequest::read(class0(), log.read_done(id)));
                        prop_assert_eq!(result, expected);
                        let told: Vec<_> = expected
                            .err()
                            .map(|err| Event::ReadDone(id, Err(err)))
                            .into_iter()
                            .collect();
                        check_events(&log, &told, &[])?;
                    }
                }
                QueueStep::Poll => {
                    if running.is_some() {
                        let deadline = after(RESPONSE_TIMEOUT).monotonic;
                        prop_assert_eq!(poll(&mut session, START), Polled::Wait(Some(deadline)));
                        check_events(&log, &[], &[])?;
                    } else if let Some(id) = queued.pop_front() {
                        let request_seq = seq.increment();
                        running = Some((id, request_seq));
                        prop_assert_eq!(poll(&mut session, START), Polled::Transmit);
                        check_events(&log, &[], &[Event::Start(TaskType::UserRead)])?;
                        // started by the last step, the session ends with it offered, unwritten
                        if index.checked_add(1) != Some(steps.len()) {
                            prop_assert_eq!(
                                send(&mut session, START),
                                Sent::Fragment(class_0_request(request_seq))
                            );
                            check_events(&log, &[], &[])?;
                        }
                    } else {
                        prop_assert_eq!(poll(&mut session, START), Polled::Wait(None));
                        check_events(&log, &[], &[])?;
                    }
                }
                QueueStep::Answer => {
                    if let Some((id, request_seq)) = running.take() {
                        receive(&mut session, &empty_response(request_seq), START);
                        check_events(
                            &log,
                            &[Event::ReadDone(id, Ok(()))],
                            &[Event::Fragment, Event::Success(TaskType::UserRead)],
                        )?;
                    }
                }
            }
        }

        match end {
            Some(reason) => {
                session.end(*reason);
            }
            None => drop(session),
        }
        // the running request, then the queued ones in order
        let told: Vec<_> = running
            .map(|(id, _)| id)
            .into_iter()
            .chain(queued)
            .map(|id| Event::ReadDone(id, Err((*err).into())))
            .collect();
        let callbacks: Vec<_> = running
            .map(|_| Event::Fail(TaskType::UserRead, *err))
            .into_iter()
            .collect();
        check_events(&log, &told, &callbacks)?;
    }
    Ok(())
}

fn queue_step() -> impl Strategy<Value = QueueStep> {
    prop_oneof![
        3 => (1..=7usize).prop_map(QueueStep::Burst),
        3 => Just(QueueStep::Poll),
        2 => Just(QueueStep::Answer),
    ]
}

/// A session that fills the queue past any capacity generated, starts the oldest request, refills
/// the slot it freed, and completes the request it started and then every queued one
fn refill_and_complete() -> Vec<QueueStep> {
    let refill = [
        QueueStep::Burst(6),
        QueueStep::Poll,
        QueueStep::Burst(2),
        QueueStep::Answer,
    ];
    let complete = [QueueStep::Poll, QueueStep::Answer].repeat(5);
    [&refill[..], &complete].concat()
}

fn queue_session() -> impl Strategy<Value = QueueSession> {
    let steps = prop_oneof![
        3 => prop::collection::vec(queue_step(), 1..=16),
        1 => Just(refill_and_complete()),
    ];
    (steps, prop::sample::select(session_ends())).prop_map(|(steps, (end, err))| QueueSession {
        steps,
        end,
        err,
    })
}

proptest! {
    #![proptest_config(proptest_config(64))]

    #[test]
    fn user_requests_follow_the_bounded_queue_model(
        capacity in (1..=5u16).prop_map(|x| NonZeroU16::new(x).unwrap()),
        sessions in prop::collection::vec(queue_session(), 1..=6),
    ) {
        run_queue_case(capacity, &sessions)?;
    }
}

// catches a queue sized other than as configured at capacities the property doesn't generate:
// truncated to a byte, or capped at the default
#[test]
fn a_queue_larger_than_a_byte_holds_its_capacity() {
    let session = QueueSession {
        steps: vec![QueueStep::Burst(258)],
        end: Some(EndReason::Disconnected),
        err: TaskErrorDetail::Disconnected,
    };
    run_queue_case(NonZeroU16::new(257).unwrap(), &[session]).unwrap();
}

// catches a queue limit applied across the master rather than per association: a full queue on one
// association refusing requests to another, or one association's capacity applied to another
#[test]
fn each_association_queues_up_to_its_own_capacity() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let one = AssociationConfig::quiet().max_queued_user_requests(NonZeroU16::MIN);
    let mut master = logged_core(&log, one);
    let other = EndpointAddress::raw(2048);
    let two = AssociationConfig::quiet().max_queued_user_requests(NonZeroU16::new(2).unwrap());
    let app = Logged(log.clone(), PhantomData);
    master
        .manage()
        .add_association(other, PhysAddr::NONE, two, app, START.monotonic)
        .unwrap();
    let mut session = master.begin_session(None);
    let full = Err(TaskErrorDetail::TooManyRequests.into());

    assert_eq!(
        session.request(OUTSTATION, UserRequest::read(class0(), log.read_done(0))),
        Ok(())
    );
    assert_eq!(
        session.request(OUTSTATION, UserRequest::read(class0(), log.read_done(1))),
        full
    );
    assert_eq!(
        session.request(other, UserRequest::read(class0(), log.read_done(2))),
        Ok(())
    );
    assert_eq!(
        session.request(other, UserRequest::read(class0(), log.read_done(3))),
        Ok(())
    );
    assert_eq!(
        session.request(other, UserRequest::read(class0(), log.read_done(4))),
        full
    );
    assert_eq!(
        log.take(),
        [Event::ReadDone(1, full), Event::ReadDone(4, full)]
    );
}

/// A file reader that never finishes taking a block, and records how its read ended
struct HoldsBlock(Log);

impl FileReader for HoldsBlock {
    fn opened(&mut self, _size: u32) -> FileAction {
        FileAction::Continue
    }

    async fn block_received(&mut self, _block_num: u32, _data: &[u8]) -> FileAction {
        core::future::pending().await
    }

    fn aborted(&mut self, err: FileError) {
        self.0.push(Event::Aborted("file", err));
    }

    fn completed(&mut self) {
        self.0.push(Event::Completed("file", true));
    }
}

// catches a file read dropped with the input future that holds it, as an I/O loop that stops while
// the reader takes a block drops it, without telling its reader: the reader would never learn how
// its read ended
#[test]
fn a_file_read_dropped_while_its_reader_takes_a_block_tells_the_reader_it_was_shut_down() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = core(Logged::<HoldsBlock>(log.clone(), PhantomData));
    let mut session = master.begin_session(None);
    let reader = Box::new(HoldsBlock(log.clone()));
    let config = FileReadConfig::default();
    session
        .request(
            OUTSTATION,
            UserRequest::read_file("f".to_string(), config, None, reader),
        )
        .unwrap();
    send(&mut session, START);
    receive(&mut session, &open_response(0), START);
    send(&mut session, START);
    log.take();
    {
        let frames = response_frames(
            OUTSTATION,
            &mut TransportSequence::default(),
            &last_block_response(1),
        );
        let input = read_input(&mut session, START, &frames).unwrap();
        assert!(poll_once(pin!(input.handle(START))).is_pending());
    }

    let shutdown = FileError::from(TaskErrorDetail::Shutdown);
    assert_eq!(log.take(), [Event::Aborted("file", shutdown)]);
}

// catches a refusal between sessions that tells a request to an association the master doesn't
// have, or no longer has, that there is no connection, as if it would be sent once there is one,
// or that refuses one to an association the master has as if it were gone
#[test]
fn between_sessions_a_request_is_refused_for_no_connection_unless_its_association_is_gone() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let other = EndpointAddress::raw(2048);
    master
        .manage()
        .add_association(
            other,
            PhysAddr::NONE,
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        )
        .unwrap();
    master.manage().remove_association(other);
    let unknown = EndpointAddress::raw(4096);

    assert_eq!(
        master.refusal(OUTSTATION),
        TaskErrorDetail::NoConnection.into()
    );
    assert_eq!(
        master.refusal(other),
        TaskErrorDetail::NoSuchAssociation(other).into()
    );
    assert_eq!(
        master.refusal(unknown),
        TaskErrorDetail::NoSuchAssociation(unknown).into()
    );
}

/// Add a class 0 poll every ten seconds to the association with `address`
fn add_class0_poll<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    address: EndpointAddress,
) -> PollId {
    let (request, period) = class0_poll(Duration::from_secs(10));
    session
        .manage()
        .add_poll(address, request, period, START.monotonic)
        .unwrap()
}

// catches poll serials numbered per association: the stale id of a poll of the removed
// association would name the poll of the association added again with its address
#[test]
fn a_poll_of_a_removed_association_is_not_found_once_its_address_is_added_again() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let stale = add_class0_poll(&mut session, OUTSTATION);
    session.manage().remove_association(OUTSTATION);
    session
        .manage()
        .add_association(
            OUTSTATION,
            PhysAddr::NONE,
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        )
        .unwrap();
    let current = add_class0_poll(&mut session, OUTSTATION);

    assert_eq!(
        session.manage().demand_poll(stale),
        Err(PollErrorDetail::NoSuchPoll(stale).into())
    );
    assert_eq!(
        session.manage().remove_poll(stale),
        Err(PollErrorDetail::NoSuchPoll(stale).into())
    );
    // the current poll was neither demanded nor removed
    assert_eq!(
        poll(&mut session, START),
        Polled::Wait(Some(after(Duration::from_secs(10)).monotonic))
    );
    assert_eq!(session.manage().remove_poll(current), Ok(()));
}

// catches a poll found by its serial alone, or by serials numbered per association: the id of one
// association's poll, paired with another association, would demand a poll
#[test]
fn a_poll_id_paired_with_another_association_is_not_found() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let other = EndpointAddress::raw(2048);
    session
        .manage()
        .add_association(
            other,
            PhysAddr::NONE,
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        )
        .unwrap();
    let id = add_class0_poll(&mut session, OUTSTATION);
    add_class0_poll(&mut session, other);
    let wrong = PollId::from_raw_parts(other, id.serial());

    assert_eq!(
        session.manage().demand_poll(wrong),
        Err(PollErrorDetail::NoSuchPoll(wrong).into())
    );
    assert_eq!(
        poll(&mut session, START),
        Polled::Wait(Some(after(Duration::from_secs(10)).monotonic))
    );
}

// catches a demand made between sessions that is lost, or a session start that restarts the
// timers of the polls, which would make the other poll wait a period from the session's start
// instead of from when it was added
#[test]
fn a_poll_demanded_between_sessions_runs_when_the_next_begins() {
    let _bound = WallClockBound::new();
    let mut master: Master<_, TestCompletions> = core(null());
    let (request, period) = class0_poll(Duration::from_secs(100));
    let id = master
        .manage()
        .add_poll(OUTSTATION, request, period, START.monotonic)
        .unwrap();
    master.manage().demand_poll(id).unwrap();
    let (request, period) = class0_poll(Duration::from_secs(10));
    master
        .manage()
        .add_poll(OUTSTATION, request, period, START.monotonic)
        .unwrap();

    let started = after(Duration::from_secs(5));
    let mut session = master.begin_session(None);
    send(&mut session, started);
    receive(&mut session, &empty_response(Sequence::new(0)), started);
    // the other poll is due one period after it was added
    assert_eq!(
        poll(&mut session, started),
        Polled::Wait(Some(after(Duration::from_secs(10)).monotonic))
    );
}

/// The frame the core offers at `now`, left unwritten
fn staged<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    now: Now,
) -> Vec<u8> {
    let Action::Transmit { tx, .. } = session.poll(now) else {
        panic!("nothing to transmit");
    };
    tx.chunk().bytes.to_vec()
}

/// A read with two headers, which a poll shares rather than holding inline
fn two_headers() -> ReadRequest {
    ReadRequest::new()
        .add_all_objects(Variation::Group1Var2)
        .add_all_objects(Variation::Group30Var1)
}

// catches a staged poll run formatted again from its poll, which it would no longer find once the
// poll is removed: offered again, the run would send no request
#[test]
fn a_staged_poll_run_offered_again_after_its_poll_is_removed_sends_the_same_request() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let id = session
        .manage()
        .add_poll(
            OUTSTATION,
            two_headers(),
            Period::from_secs(10),
            START.monotonic,
        )
        .unwrap();
    let due = after(Duration::from_secs(10));
    let first = staged(&mut session, due);

    session.manage().remove_poll(id).unwrap();
    assert_eq!(staged(&mut session, due), first);
}

/// A command with 40 CROBs, whose 527-byte request takes three frames: 249 bytes in each of the
/// first two, and 29 in the last
fn forty_crobs() -> CommandHeaders {
    let mut builder = CommandBuilder::new();
    for index in 0..40 {
        builder.add_u16(Group12Var1::from_op_type(OpType::LatchOn), index);
    }
    builder.build()
}

/// The length of [`forty_crobs`]' request
const FORTY_CROBS: Option<usize> = Some(527);

/// A core with one quiet association, whose application is `app`, and a transmit buffer that
/// holds requests of several frames
fn multi_frame_core<A: MasterApplication>(app: A) -> Master<A, TestCompletions> {
    let master = MasterConfig::new(EndpointAddress::raw(1));
    core_configured(&master, app, AssociationConfig::quiet())
}

/// Queue a direct operate of [`forty_crobs`], returning the receiver of its outcome
fn queue_forty_crobs<A: MasterApplication>(
    session: &mut Session<'_, A, TestCompletions>,
) -> Receiver<Result<(), CommandError>> {
    let (promise, rx) = test_result();
    session
        .request(
            OUTSTATION,
            UserRequest::operate(CommandMode::DirectOperate, forty_crobs(), promise),
        )
        .unwrap();
    rx
}

/// A frame of `len` bytes formatted and not yet written, after which the fragment continues at
/// `next`, or ends
fn ready(len: u16, next: Option<usize>) -> Transmission {
    Transmission::Ready {
        len: NonZeroU16::new(len).unwrap(),
        next: next.and_then(NonZeroUsize::new),
    }
}

/// Write the frame the core offers at `now`, returning it, and whether the transmission goes on
fn write_frame<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    now: Now,
) -> (Vec<u8>, bool) {
    let Action::Transmit { tx, .. } = session.poll(now) else {
        panic!("nothing to transmit");
    };
    let frame = tx.chunk().bytes.to_vec();
    let more = commit(tx, now);
    (frame, more)
}

/// The transport header of a frame the master wrote
fn transport_header(frame: &[u8]) -> u8 {
    frame[10]
}

// catches a request formatted again from its task for each frame, which starts it over at its
// first frame, or formats it again whole for each, and one whose formatted request isn't kept
// while its frames go out
#[test]
fn a_request_is_formatted_once_and_its_frames_offered_from_the_formatted_request() {
    let _bound = WallClockBound::new();
    let mut master = multi_frame_core(null());
    let mut session = master.begin_session(None);
    let _rx = queue_forty_crobs(&mut session);

    // the first poll formats the request and its first frame, which takes sequence 0
    let first = staged(&mut session, START);
    assert_eq!(
        session.formatting(),
        (Some((FORTY_CROBS, ready(292, Some(249)))), 1)
    );
    // offered again unwritten, it's the same frame, and nothing more is formatted
    assert_eq!(write_frame(&mut session, START), (first, true));
    assert_eq!(
        session.formatting(),
        (Some((FORTY_CROBS, Transmission::Next(249))), 1)
    );

    // a byte of the second frame's part of the formatted request changed in place, which only a
    // request formatted once keeps: the index of CROB 20
    let mut expected = session.tx_buffer().get(527).unwrap().to_vec();
    expected[267] = 0xAA;
    let mut cursor = session.tx_buffer().write_cursor();
    cursor.seek_to(267).unwrap();
    cursor.write_u8(0xAA).unwrap();

    let (second, more) = write_frame(&mut session, START);
    assert_eq!((transport_header(&second), more), (0x01, true));
    assert_eq!(test_data::user_data(&second).unwrap().1, expected[249..498]);
    assert_eq!(
        session.formatting(),
        (Some((FORTY_CROBS, Transmission::Next(498))), 2)
    );
    let (last, more) = write_frame(&mut session, START);
    assert_eq!((transport_header(&last), more), (0x82, false));
    assert_eq!(session.formatting(), (None, 3));
}

// catches a frame offered again that is formatted again, taking another sequence number, one
// dropped instead of offered again, and a response timer that starts before the last frame is
// written, or at the poll that offers it instead of when it's written
#[test]
fn a_dropped_middle_frame_is_offered_again_and_the_response_timer_starts_after_the_last_frame() {
    let _bound = WallClockBound::new();
    let mut master = multi_frame_core(null());
    let mut session = master.begin_session(None);
    let _rx = queue_forty_crobs(&mut session);

    let (first, _) = write_frame(&mut session, START);
    let middle = staged(&mut session, after(Duration::from_secs(1)));
    // the response timeout passes while the middle frame waits
    let resumed = after(Duration::from_secs(10));
    assert_eq!(write_frame(&mut session, resumed), (middle.clone(), true));
    let Action::Transmit { tx, .. } = session.poll(after(Duration::from_secs(11))) else {
        panic!("nothing to transmit");
    };
    let last = tx.chunk().bytes.to_vec();
    let written = after(Duration::from_secs(12));
    assert!(!commit(tx, written));

    // FIR with sequence 0, then 1, then FIN with 2
    assert_eq!(
        [first, middle, last].map(|frame| transport_header(&frame)),
        [0x40, 0x01, 0x82]
    );
    let deadline = written.monotonic.saturating_add(RESPONSE_TIMEOUT);
    assert_eq!(poll(&mut session, written), Polled::Wait(Some(deadline)));
}

// catches a command without acknowledgement completed by the write of its first frame, or by
// the poll that offers its last frame instead of that frame's write; and one after which the
// master waits more than once, or not at all, before it runs the scheduler
#[test]
fn a_command_without_acknowledgement_completes_once_its_last_frame_is_written() {
    let _bound = WallClockBound::new();
    let mut master = multi_frame_core(null());
    let mut session = master.begin_session(None);
    let (promise, rx) = test_result();
    session
        .request(
            OUTSTATION,
            UserRequest::operate_no_ack(forty_crobs(), promise),
        )
        .unwrap();

    for _ in 0..2 {
        assert!(write_frame(&mut session, START).1);
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
    }
    let Action::Transmit { tx: last, .. } = session.poll(START) else {
        panic!("nothing to transmit");
    };
    assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
    assert!(!commit(last, START));
    assert_eq!(rx.try_recv(), Ok(Ok(())));
    assert_eq!(poll(&mut session, START), due(START));
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
}

// catches a command completed by its write that leaves the next poll to start the next task at
// once: I/O code takes what its application asks for where it waits, so a run of such commands
// would let nothing in between them, such as a request to disable communication
#[test]
fn a_command_completed_by_its_write_is_followed_by_a_wait_before_the_next_task() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let mut queue = || {
        let (promise, rx) = test_result();
        let headers =
            CommandBuilder::single_header_u16(Group12Var1::from_op_type(OpType::LatchOn), 3);
        session
            .request(OUTSTATION, UserRequest::operate_no_ack(headers, promise))
            .unwrap();
        rx
    };
    let (first, second) = (queue(), queue());

    send(&mut session, START);
    assert_eq!(first.try_recv(), Ok(Ok(())));
    assert_eq!(poll(&mut session, START), due(START));
    assert_eq!(second.try_recv(), Err(TryRecvError::Empty));
    send(&mut session, START);
    assert_eq!(second.try_recv(), Ok(Ok(())));
}

// catches a collector whose frame budget is what the default transmit buffer holds, which would
// reject a valid request in more frames from a master with a larger buffer
#[test]
fn a_request_in_more_frames_than_the_default_buffer_holds_is_collected_whole() {
    let _bound = WallClockBound::new();
    let master =
        MasterConfig::new(EndpointAddress::raw(1)).tx_buffer_size(BufferSize::saturating(4096));
    let mut master: Master<_, TestCompletions> =
        core_configured(&master, null(), AssociationConfig::quiet());
    let mut session = master.begin_session(None);
    let block = vec![0x55; 3000];
    let (promise, _rx) = test_result();
    session
        .request(
            OUTSTATION,
            UserRequest::write_file_block(
                FileHandle::new(HANDLE),
                BlockNumber::default(),
                block.clone(),
                promise,
            ),
        )
        .unwrap();

    // FIR, FIN and sequence 0, WRITE, then one g70v5 of 3008 bytes: the handle, block 0 and the
    // data, in 13 frames
    let mut expected = vec![0xC0, 0x02, 70, 5, 0x5B, 0x01, 0xC0, 0x0B];
    expected.extend(HANDLE.to_le_bytes());
    expected.extend([0, 0, 0, 0]);
    expected.extend(block);
    assert_eq!(send(&mut session, START), Sent::Fragment(expected));
}

// catches a setup's poll whose timer starts at another time than its add's: the add of its
// association, or the first poll of the master built from the setup
#[test]
fn the_timer_of_a_poll_added_to_a_setup_starts_at_the_time_of_its_add() {
    let _bound = WallClockBound::new();
    let mut setup = MasterSetup::new();
    setup
        .add_association(
            OUTSTATION,
            PhysAddr::NONE,
            AssociationConfig::quiet(),
            null(),
            after(Duration::from_secs(5)).monotonic,
        )
        .unwrap()
        .add_poll(
            class0(),
            Period::from_secs(10),
            after(Duration::from_secs(8)).monotonic,
        );
    let mut master: Master<_, TestCompletions> =
        Master::stream(&master_config(), setup, LinkErrorMode::Close);
    let mut session = master.begin_session(None);
    let Action::Wait { deadline, .. } = session.poll(after(Duration::from_secs(12))) else {
        panic!("expected the wait for the poll");
    };
    assert_eq!(
        deadline,
        Some(MonotonicTime::from_elapsed(Duration::from_secs(18)))
    );
}

// catches a session begun with the header that identified its connection that drops the header,
// so a link status request the outstation sent first would never be answered
#[test]
fn a_session_begun_with_an_identifying_header_answers_it() {
    let _bound = WallClockBound::new();
    let mut master: Master<NullHandler, TestCompletions> = stream_master(&master_config());
    let request = link_status_request_from(OUTSTATION);
    let header: [u8; 10] = request.as_slice().try_into().unwrap();
    let identity = LinkIdentity::from_header(&header).unwrap();
    let mut session = master.begin_session(Some(identity));
    let Action::Transmit { tx, .. } = session.poll(START) else {
        panic!("expected the reply to the header");
    };
    let chunk = tx.chunk();
    // LINK_STATUS from the master, DIR set, to the outstation that sent the header
    assert_eq!(chunk.bytes[3], 0x8B);
    assert_eq!(chunk.bytes[4..6], OUTSTATION.raw_value().to_le_bytes());
}

// catches a session end that leaves a request partly written in place, so the next session would
// go on with its remaining frames, a session start that keeps the transport sequence where the
// session before left it, or an application sequence taken again for each frame of a request
#[test]
fn a_session_that_ends_mid_request_fails_it_and_the_next_session_starts_over() {
    let _bound = WallClockBound::new();
    let mut master = multi_frame_core(null());
    let mut session = master.begin_session(None);
    let rx = queue_forty_crobs(&mut session);
    assert!(write_frame(&mut session, START).1);
    // the second frame offered, not written
    assert_matches!(session.poll(START), Action::Transmit { .. });

    #[cfg(feature = "std")]
    let lost = EndReason::Io(std::io::ErrorKind::ConnectionReset.into());
    #[cfg(not(feature = "std"))]
    let lost = EndReason::Disconnected;
    let master = session.end(lost);
    assert_eq!(rx.try_recv(), Ok(Err(TaskErrorDetail::from(lost).into())));
    assert_eq!(master.formatting().0, None);

    let resumed = after(Duration::from_secs(1));
    let mut session = master.begin_session(None);
    let _rx = queue_forty_crobs(&mut session);
    let (first, _) = write_frame(&mut session, resumed);
    // FIR with sequence 0, and the application sequence after the request the session ended in
    assert_eq!(transport_header(&first), 0x40);
    assert_eq!(first[11], 0xC1);
    assert_eq!(
        session.formatting(),
        (Some((FORTY_CROBS, Transmission::Next(249))), 1)
    );
}

// catches a transmission kept by the removal of another association that starts over at its
// first frame: the outstation would get the request's first segment twice, with a new sequence
#[test]
fn removing_another_association_mid_request_keeps_its_frame_progress() {
    let _bound = WallClockBound::new();
    let mut master = multi_frame_core(null());
    let mut session = master.begin_session(None);
    let other = EndpointAddress::raw(2048);
    session
        .manage()
        .add_association(
            other,
            PhysAddr::NONE,
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        )
        .unwrap();
    let _rx = queue_forty_crobs(&mut session);
    assert!(write_frame(&mut session, START).1);

    assert!(session.manage().remove_association(other).is_some());
    let (second, more) = write_frame(&mut session, START);
    // the second segment, sequence 1, neither FIR nor FIN
    assert_eq!((transport_header(&second), more), (0x01, true));
}

/// The bytes of a chunk and where they go
fn owned(chunk: Chunk<'_>) -> (Vec<u8>, PhysAddr) {
    (chunk.bytes.to_vec(), chunk.destination)
}

/// Read the bytes of `frame` from `source` into the session at `now`, and leave the link-layer
/// reply it owes unwritten, as an I/O loop whose write of it doesn't complete does, returning the
/// reply and where it goes
fn hold_reply<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    now: Now,
    frame: &[u8],
    source: PhysAddr,
) -> (Vec<u8>, PhysAddr) {
    let Action::Wait { read, .. } = session.poll(now) else {
        panic!("nothing to read");
    };
    assert_eq!(fill(read, frame, source), frame.len());
    let Action::Transmit { tx, .. } = session.poll(now) else {
        panic!("expected a reply");
    };
    owned(tx.chunk())
}

/// Write the link-layer reply the session owes at `now`, which must be `reply`, with nothing
/// scheduled or formatted behind it, and which ends its write
fn write_owed_reply<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    now: Now,
    reply: &(Vec<u8>, PhysAddr),
) {
    let Action::Transmit { tx, .. } = session.poll(now) else {
        panic!("the reply was lost");
    };
    assert_eq!(&owned(tx.chunk()), reply);
    // no task is started, so no request is formatted and no sequence number taken
    assert_eq!(tx.core().formatting(), (None, 0));
    assert!(!commit(tx, now));
}

// catches a poll that runs the scheduler while a link-layer reply is owed, which would start,
// number and format a request ahead of the reply; a written reply followed by the frame of a
// request, ahead of the input the reply's frame carried; a reply or that input lost when its
// token is dropped; and input taken by a handling future dropped before it's polled
#[test]
fn an_owed_reply_goes_before_the_scheduler_and_its_input_before_a_request_queued_meanwhile() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let reply = hold_reply(&mut session, START, &OUTSTATION_REQUEST, PhysAddr::NONE);
    assert_eq!(reply, (MASTER_REPLY.to_vec(), PhysAddr::NONE));
    let _rx = queue_read(&mut session, class0());

    write_owed_reply(&mut session, START, &reply);
    // the link status request the reply answered is input once the reply is written, and stays
    // input while its token, or a future that would handle it, is dropped unpolled
    assert_eq!(poll(&mut session, START), Polled::Input);
    let Action::Input { input, .. } = session.poll(START) else {
        panic!("the link status request was lost with its token");
    };
    drop(input.handle(START));
    let Action::Input { input, .. } = session.poll(START) else {
        panic!("the link status request was lost with an unpolled future");
    };
    assert_eq!(poll_once(pin!(input.handle(START))), Poll::Ready(()));
    // only then the READ, with sequence 0, class 0
    assert_eq!(
        send(&mut session, START),
        Sent::Fragment(vec![0xC0, 0x01, 0x3C, 0x01, 0x06])
    );
    assert_eq!(
        poll(&mut session, START),
        Polled::Wait(Some(after(RESPONSE_TIMEOUT).monotonic))
    );
}

// catches a poll that runs the scheduler while a link-layer reply is owed, failing a request it
// can't format before the reply is written, and a reply, or a request's failure, lost behind the
// other
#[test]
fn a_request_that_cannot_be_formatted_fails_once_an_owed_reply_is_written() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let reply = hold_reply(&mut session, START, &OUTSTATION_REQUEST, PhysAddr::NONE);
    let rx = queue_read(
        &mut session,
        ReadRequest::new().add_all_objects(Variation::Group0(0)),
    );

    write_owed_reply(&mut session, START, &reply);
    assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
    let Action::Input { input, .. } = session.poll(START) else {
        panic!("the link status request was lost");
    };
    assert_eq!(poll_once(pin!(input.handle(START))), Poll::Ready(()));
    assert_eq!(poll(&mut session, START), due(START));
    let undefined = BadEncoding::UndefinedVariation(Variation::Group0(0));
    assert_eq!(rx.try_recv(), Ok(Err(undefined.into())));
}

/// A link reset from the outstation, then `fragment` in confirmed user data with FCB set, each of
/// which the master ACKs
fn reset_then_confirmed(fragment: &[u8]) -> Vec<u8> {
    let header = |control: u8| {
        Header::new(
            ControlField::from(control),
            EndpointAddress::raw(1).wrap(),
            OUTSTATION.wrap(),
        )
    };
    [
        // PRM set, RESET_LINK_STATES
        test_data::header_only(header(0x40)),
        // PRM, FCB and FCV set, CONFIRMED_USER_DATA
        test_data::data_frame(header(0x73), test_data::segment(true, true, 0), fragment),
    ]
    .concat()
}

// catches a poll that checks a response's deadline before it processes what was read, so a
// response read in time, in a frame behind another whose ACK took until after the deadline to
// write, would fail its READ with a timeout
#[test]
fn a_response_held_behind_its_acks_completes_its_read_though_its_deadline_passed() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let rx = queue_read(&mut session, class0());
    assert_eq!(
        send(&mut session, START),
        Sent::Fragment(vec![0xC0, 0x01, 0x3C, 0x01, 0x06])
    );
    let response_deadline = Some(after(RESPONSE_TIMEOUT).monotonic);
    let bytes = reset_then_confirmed(&empty_response(Sequence::default()));
    {
        let Action::Wait { read, deadline, .. } = session.poll(START) else {
            panic!("expected a read");
        };
        assert_eq!(deadline, response_deadline);
        assert_eq!(fill(read, &bytes, PhysAddr::NONE), bytes.len());
    }
    // the first ACK is written a second after the response's deadline, and the second, to
    // the frame that carries the response, is offered then
    let late = after(Duration::from_secs(6));
    for now in [START, late] {
        let Action::Transmit { tx, .. } = session.poll(now) else {
            panic!("expected an ACK");
        };
        assert!(!commit(tx, late));
    }
    let Action::Input { input, .. } = session.poll(late) else {
        panic!("expected the response, not its timeout");
    };
    assert_eq!(poll_once(pin!(input.handle(late))), Poll::Ready(()));
    assert_eq!(rx.try_recv(), Ok(Ok(())));
    assert_eq!(poll(&mut session, late), Polled::Wait(None));
}

// catches a poll that checks a response's deadline before it has the receive side process what
// was read: a response read in time, with the poll after the read coming once the deadline
// passed, would fail its READ with a timeout and then be dropped as unexpected
#[test]
fn a_response_read_before_its_deadline_completes_its_read_at_a_poll_that_comes_after_it() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None);
    let rx = queue_read(&mut session, class0());
    send(&mut session, START);
    let in_time = after(RESPONSE_TIMEOUT.saturating_sub(Duration::from_millis(1)));
    let frames = response_frames(
        OUTSTATION,
        &mut TransportSequence::default(),
        &empty_response(Sequence::default()),
    );
    let Action::Wait { read, .. } = session.poll(in_time) else {
        panic!("expected a read");
    };
    assert_eq!(fill(read, &frames, PhysAddr::NONE), frames.len());

    let late = after(RESPONSE_TIMEOUT);
    let Action::Input { input, .. } = session.poll(late) else {
        panic!("expected the response");
    };
    assert_eq!(poll_once(pin!(input.handle(late))), Poll::Ready(()));
    assert_eq!(rx.try_recv(), Ok(Ok(())));
}

// catches a poll that offers an owed link-layer reply without taking the time: the master's last
// entry would stay at the poll before, so a periodic poll whose READ the end of the session
// interrupts would run again a period after that one
#[test]
fn a_poll_that_only_offers_an_owed_reply_counts_as_the_last_entry() {
    let _bound = WallClockBound::new();
    let period = Duration::from_secs(10);
    let mut master = core_with_polls(null(), [class0_poll(period)]);
    let mut session = master.begin_session(None);
    send(&mut session, after(period));
    // a link status request, whose reply is offered at 11 s, and again at 13 s
    hold_reply(
        &mut session,
        after(Duration::from_secs(11)),
        &OUTSTATION_REQUEST,
        PhysAddr::NONE,
    );
    let last = after(Duration::from_secs(13));
    assert_eq!(poll(&mut session, last), Polled::Transmit);

    let master = session.end(EndReason::Disabled);
    let mut session = master.begin_session(None);
    assert_eq!(
        poll(&mut session, after(Duration::from_secs(14))),
        Polled::Wait(Some(last.monotonic.saturating_add(period)))
    );
}

// catches the write of a link-layer reply that doesn't take the time: the master's last entry
// would stay at the poll that offered the reply, so a periodic poll whose READ the end of the
// session interrupts would run again a period after that one
#[test]
fn the_write_of_a_link_layer_reply_counts_as_the_last_entry() {
    let _bound = WallClockBound::new();
    let period = Duration::from_secs(10);
    let mut master = core_with_polls(null(), [class0_poll(period)]);
    let mut session = master.begin_session(None);
    send(&mut session, after(period));
    // a link status request, whose reply is offered at 11 s and written at 13 s
    let offered = after(Duration::from_secs(11));
    let Action::Wait { read, .. } = session.poll(offered) else {
        panic!("nothing to read");
    };
    let request = OUTSTATION_REQUEST;
    assert_eq!(fill(read, &request, PhysAddr::NONE), request.len());
    let Action::Transmit { tx, .. } = session.poll(offered) else {
        panic!("expected a reply");
    };
    let written = after(Duration::from_secs(13));
    assert!(!commit(tx, written));

    let master = session.end(EndReason::Disabled);
    let mut session = master.begin_session(None);
    assert_eq!(
        poll(&mut session, after(Duration::from_secs(14))),
        Polled::Wait(Some(written.monotonic.saturating_add(period)))
    );
}

// catches a periodic poll whose next run counts from an entry before the master looks for its next
// task, such as one that only offers a link-layer reply, or is counted only once no request is
// queued, so the read queued behind it would delay it further
#[test]
fn a_periodic_poll_counts_its_next_run_from_when_the_master_looks_for_the_next_task() {
    let _bound = WallClockBound::new();
    let period = Duration::from_secs(10);
    let mut master = core_with_polls(null(), [class0_poll(period)]);
    let mut session = master.begin_session(None);
    send(&mut session, after(period));
    // the READ's response, which completes it, and a link status request read with it
    let frames = [
        response_frames(
            OUTSTATION,
            &mut TransportSequence::default(),
            &empty_response(Sequence::default()),
        ),
        OUTSTATION_REQUEST.to_vec(),
    ]
    .concat();
    let completed = after(Duration::from_secs(11));
    let input = read_input(&mut session, completed, &frames).expect("the response");
    assert_eq!(poll_once(pin!(input.handle(completed))), Poll::Ready(()));
    let _read = queue_read(&mut session, class0_poll(period).0);

    // the link-layer reply goes first, and its write takes 5 s
    let Action::Transmit { tx, .. } = session.poll(after(Duration::from_secs(12))) else {
        panic!("expected a reply");
    };
    let written = after(Duration::from_secs(17));
    assert!(!commit(tx, written));
    let Action::Input { input, .. } = session.poll(written) else {
        panic!("the link status request was lost");
    };
    assert_eq!(poll_once(pin!(input.handle(written))), Poll::Ready(()));

    // the master looks for the next task, which is the read
    let looked = after(Duration::from_secs(19));
    send(&mut session, looked);
    let answered = after(Duration::from_secs(20));
    receive(&mut session, &empty_response(Sequence::new(1)), answered);
    assert_eq!(
        poll(&mut session, answered),
        Polled::Wait(Some(looked.monotonic.saturating_add(period)))
    );
}

/// The UDP addresses of the association's outstation and of another peer
fn udp_peers() -> (PhysAddr, PhysAddr) {
    let addr = |port| PhysAddr::from(core::net::SocketAddr::from(([127, 0, 0, 1], port)));
    (addr(20000), addr(20001))
}

// catches a reply sent to where the request after it goes rather than to the peer it answers,
// whether offered where the master would wait or again after its token was dropped, and a request
// sent to the peer the reply went to
#[test]
fn a_udp_reply_goes_to_the_peer_it_answers_and_the_request_after_it_to_its_outstation() {
    let _bound = WallClockBound::new();
    let (outstation, other) = udp_peers();
    let mut master: Master<_, TestCompletions> = udp_master(&master_config());
    let mut session = master.begin_session(None);
    session
        .manage()
        .add_association(
            OUTSTATION,
            outstation,
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        )
        .unwrap();
    let reply = hold_reply(&mut session, START, &OUTSTATION_REQUEST, other);
    assert_eq!(reply, (MASTER_REPLY.to_vec(), other));
    let (promise, _rx) = test_result();
    session
        .request(OUTSTATION, UserRequest::check_link_status(promise))
        .unwrap();

    write_owed_reply(&mut session, START, &reply);
    let Action::Input { input, .. } = session.poll(START) else {
        panic!("the link status request was lost");
    };
    assert_eq!(poll_once(pin!(input.handle(START))), Poll::Ready(()));
    let Action::Transmit { tx, .. } = session.poll(START) else {
        panic!("nothing to transmit");
    };
    assert_eq!(
        tx.chunk(),
        Chunk {
            bytes: &MASTER_REQUEST,
            destination: outstation,
        }
    );
}

// catches a UDP master that refuses an association without a destination: on a socket connected to
// its one outstation, the I/O code sends without an address, so the request carries none
#[test]
fn a_udp_master_on_a_connected_socket_sends_its_requests_without_a_destination() {
    let _bound = WallClockBound::new();
    let mut master: Master<_, TestCompletions> = udp_master(&master_config());
    let mut session = master.begin_session(None);
    session
        .manage()
        .add_association(
            OUTSTATION,
            PhysAddr::NONE,
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        )
        .unwrap();
    let (promise, _rx) = test_result();
    session
        .request(OUTSTATION, UserRequest::check_link_status(promise))
        .unwrap();

    let Action::Transmit { tx, .. } = session.poll(START) else {
        panic!("nothing to transmit");
    };
    assert_eq!(
        tx.chunk(),
        Chunk {
            bytes: &MASTER_REQUEST,
            destination: PhysAddr::NONE,
        }
    );
}

// catches an unsolicited confirm sent where the association that accepted the response sends its
// requests instead of where the response came from: an outstation that answers from another
// socket than it's configured at would never get its confirm, and would repeat the response
#[test]
fn a_udp_unsolicited_confirm_goes_to_the_sender_of_the_response() {
    let _bound = WallClockBound::new();
    let (configured, sender) = udp_peers();
    let mut master: Master<_, TestCompletions> = udp_master(&master_config());
    let mut session = master.begin_session(None);
    session
        .manage()
        .add_association(
            OUTSTATION,
            configured,
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        )
        .unwrap();
    let unsolicited = Sequence::default();
    let frames = response_frames(
        OUTSTATION,
        &mut TransportSequence::default(),
        &unsol_null(unsolicited, false),
    );
    let input = feed(&mut session, START, &frames, sender).expect("the frames held no input");
    assert_eq!(poll_once(pin!(input.handle(START))), Poll::Ready(()));

    let Action::Transmit { tx, .. } = session.poll(START) else {
        panic!("expected the confirm");
    };
    let chunk = tx.chunk();
    assert_eq!(chunk.destination, sender);
    // after the link header and the transport header
    assert_eq!(chunk.bytes[11..13], unsol_confirm(unsolicited)[..]);
}

/// The length of the space `session` lends for a read, which must owe no reply and hold no input
fn read_space(session: &mut Session<'_, NullHandler, TestCompletions>) -> usize {
    let Action::Wait { mut read, .. } = session.poll(START) else {
        panic!("expected a read");
    };
    read.space().len()
}

// catches a session that begins with what the session before left, whether that one ended or was
// dropped: the reply it left unwritten would be offered on the new connection, and the part of a
// frame it read would be joined to the new connection's bytes, leaving less than the whole buffer
// to read into
#[test]
fn a_new_session_starts_without_what_the_last_one_read() {
    let _bound = WallClockBound::new();
    let dropped: fn(Session<'_, NullHandler, TestCompletions>) = |session| drop(session);
    let ended: fn(Session<'_, NullHandler, TestCompletions>) = |session| {
        session.end(EndReason::Disabled);
    };
    for end in [dropped, ended] {
        let mut master = core(null());
        let whole = read_space(&mut master.begin_session(None));
        let mut session = master.begin_session(None);
        // the session ends with a reply unwritten, the input it holds up and part of a frame
        // unread
        let read = [&OUTSTATION_REQUEST[..], &OUTSTATION_REQUEST[..4]].concat();
        hold_reply(&mut session, START, &read, PhysAddr::NONE);
        end(session);

        let mut session = master.begin_session(None);
        assert_eq!(read_space(&mut session), whole);
    }
}

// catches a request dropped with a driver's queue whose requester never hears of it, and one failed
// with another error than the driver's
#[test]
fn an_unsubmitted_request_reports_shutdown_unless_explicitly_failed() {
    let _bound = WallClockBound::new();
    type R = UserRequest<Logged<LoggedReader>, TestCompletions>;
    let log = Log::default();
    drop(R::read(class0(), log.task_sink("read")));
    drop(R::synchronize_time(
        TimeSyncProcedure::Lan,
        log.sink("time"),
    ));
    drop(R::read_directory(
        "d".to_string(),
        FileReadConfig::default(),
        None,
        log.directory_sink("dir"),
    ));
    drop(R::read_file(
        "f".to_string(),
        FileReadConfig::default(),
        None,
        log.reader("file"),
    ));
    let err = FileError::from(TaskErrorDetail::Shutdown);
    assert_eq!(
        log.take(),
        [
            Event::Failed("read", TaskErrorDetail::Shutdown),
            Event::Completed("time", false),
            Event::Aborted("dir", err),
            Event::Aborted("file", err),
        ]
    );
    let master = logged_core(&log, AssociationConfig::quiet());
    R::read(class0(), log.task_sink("refused")).fail(master.refusal(OUTSTATION));
    assert_eq!(
        log.take(),
        [Event::Failed("refused", TaskErrorDetail::NoConnection)]
    );
}
