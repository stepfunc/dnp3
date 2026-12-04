// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Checks of the master core driven directly, without the Tokio driver

use std::cell::Cell;
use std::pin::pin;
use std::rc::Rc;
use std::task::Poll;
use std::time::Duration;

use scursor::WriteCursor;

use super::core::{MasterCore, Output, Running};
use crate::app::format::free_format::FreeFormat;
use crate::app::format::write::HeaderWriter;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::ParsedFragment;
use crate::app::{BufferSize, FileStatus, Group70Var4, Group70Var5};
use crate::link::EndpointAddress;
use crate::master::association::{AssociationConfig, AssociationMap, MasterClock};
use crate::master::build_task;
use crate::master::messages::AssociationMsgType;
use crate::master::test_fixtures::{fragment_addr, null, NullHandler};
use crate::master::{
    FileAction, FileError, FileReadConfig, FileReader, MasterApplication, NoReader, ReadHandler,
};
use crate::transport::TransportResponse;
use crate::util::clock::{MonotonicClock, MonotonicTime};
use crate::util::test_support::poll_once;

const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);
const HANDLE: u32 = 7;

struct TestClock(Cell<MonotonicTime>);

impl TestClock {
    fn new() -> Self {
        Self(Cell::new(MonotonicTime::from_elapsed(Duration::ZERO)))
    }
}

impl MonotonicClock for TestClock {
    fn now(&self) -> MonotonicTime {
        self.0.get()
    }
}

/// A core with one quiet association, whose application is `app`
fn core<A: MasterApplication, C: MasterClock>(app: A, clock: C) -> MasterCore<A, C> {
    let mut associations = AssociationMap::with_clock(clock);
    associations
        .register(fragment_addr(OUTSTATION), AssociationConfig::quiet(), app)
        .unwrap();
    MasterCore::new(BufferSize::min(), associations)
}

/// A response with sequence `seq` that carries one free-format object
fn response<T: FreeFormat>(seq: u8, object: &T) -> Vec<u8> {
    let mut buffer = [0; 64];
    let mut cursor = WriteCursor::new(&mut buffer);
    cursor.write_bytes(&[0xC0 | seq, 0x81, 0x00, 0x00]).unwrap();
    HeaderWriter::new(&mut cursor)
        .write_free_format(object)
        .unwrap();
    cursor.written().to_vec()
}

/// The OPEN response that grants the file
fn open_response(seq: u8) -> Vec<u8> {
    response(
        seq,
        &Group70Var4 {
            file_handle: HANDLE,
            file_size: 3,
            max_block_size: 64,
            request_id: 0,
            status_code: FileStatus::Success,
            text: "",
        },
    )
}

/// The READ response with the file's one block
fn last_block_response(seq: u8) -> Vec<u8> {
    response(
        seq,
        &Group70Var5 {
            file_handle: HANDLE,
            block_number: 0x8000_0000,
            file_data: b"abc",
        },
    )
}

/// Write the request the running task staged
fn send<A: MasterApplication, C: MasterClock>(running: &mut Running<'_, A, C>) {
    match running.poll() {
        Output::Transmit(tx) => tx.sent(),
        Output::Wait(_) | Output::Schedule => panic!("nothing to transmit"),
    }
}

/// Pass the outstation's fragment to the running task, which handles it in one poll
fn receive<A: MasterApplication, C: MasterClock>(running: &mut Running<'_, A, C>, fragment: &[u8]) {
    let response = ParsedFragment::parse(ParseOptions::default(), fragment)
        .unwrap()
        .to_response()
        .unwrap();
    let input = TransportResponse::Response(fragment_addr(OUTSTATION), response);
    let fut = pin!(running.handle_input(input));
    assert!(matches!(poll_once(fut), Poll::Ready(())));
}

/// Neither `Send` nor `'static`, and holds `!Send` state across an await
struct LocalReader<'a> {
    blocks: Rc<Cell<usize>>,
    data: &'a mut Vec<u8>,
}

impl FileReader for LocalReader<'_> {
    fn opened(&mut self, _size: u32) -> FileAction {
        FileAction::Continue
    }

    async fn block_received(&mut self, _block_num: u32, data: &[u8]) -> FileAction {
        let blocks = self.blocks.clone();
        std::future::ready(()).await;
        blocks.set(blocks.get().saturating_add(1));
        self.data.extend_from_slice(data);
        FileAction::Continue
    }

    fn aborted(&mut self, _err: FileError) {}

    fn completed(&mut self) {}
}

/// An application whose file reader is a [`LocalReader`]
struct LocalApplication<'a>(std::marker::PhantomData<&'a ()>);

impl ReadHandler for LocalApplication<'_> {}

impl<'a> MasterApplication for LocalApplication<'a> {
    type RequestReader = NoReader;
    type FileReader = LocalReader<'a>;
}

// a build check: a `Send` or `'static` bound left on the core, on the application, or on a
// response task's future stops this from compiling
#[test]
fn core_runs_a_borrowed_reader_that_is_not_send() {
    let clock = TestClock::new();
    let blocks = Rc::new(Cell::new(0));
    let mut data = Vec::new();
    {
        let reader = LocalReader {
            blocks: blocks.clone(),
            data: &mut data,
        };
        let mut core = core(LocalApplication(std::marker::PhantomData), &clock);
        let task =
            build_task::read_file("f.txt".to_string(), FileReadConfig::default(), reader, None);
        let Ok(association) = core.associations().get_mut(OUTSTATION) else {
            panic!("no association");
        };
        association.process_message(AssociationMsgType::QueueTask(task.into()), true);

        let (mut running, _span) = core.schedule();
        send(&mut running);
        receive(&mut running, &open_response(0));
        send(&mut running);
        receive(&mut running, &last_block_response(1));
    }
    assert_eq!(blocks.get(), 1);
    assert_eq!(data, b"abc");
}

/// The most the future of `handle_input` may take for an application whose callbacks are ready at
/// once, as the bindings' are: what it took before the application became a type parameter, with
/// room for a little growth, but not for a buffer held across an await
const HANDLE_INPUT_FUTURE_BUDGET: usize = 2672;

#[test]
fn handle_input_future_fits_its_budget() {
    let clock = TestClock::new();
    let mut core: MasterCore<NullHandler, _> = core(null(), &clock);
    let (mut running, _span) = core.schedule();
    let fragment = open_response(0);
    let response = ParsedFragment::parse(ParseOptions::default(), &fragment)
        .unwrap()
        .to_response()
        .unwrap();
    let fut = running.handle_input(TransportResponse::Response(
        fragment_addr(OUTSTATION),
        response,
    ));
    let size = std::mem::size_of_val(&fut);
    assert!(size <= HANDLE_INPUT_FUTURE_BUDGET, "{size} bytes");
}
