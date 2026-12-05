// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Unit tests for [`OutstationCore`]'s sans-I/O contract (a dropped `Transmit` leaving its response
//! staged, in-flight drop recovery on an abandoned input, confirm-wait tracking, and callback
//! DB-lock reentrancy) and cancellable-write tests on [`OutstationTask`].

use std::cell::Cell;
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::pin::pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use crate::app::attr::{AttrProp, AttrSet, Attribute, OwnedAttrValue, OwnedAttribute, StringAttr};
use crate::app::control::{CommandStatus, Group12Var1};
use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::app::{BufferSize, FunctionCode, RequestHeader, Sequence, Timeout, Timestamp};
use crate::decode::DecodeLevel;
use crate::link::header::BroadcastConfirmMode;
use crate::link::{test_data, EndpointAddress, LinkConfig};
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::{
    Add, AnalogInputConfig, BinaryInputConfig, CounterConfig, DatabaseAccess, DatabaseConfig,
    DatabaseHandle, DatabaseOwner, EventBinaryInputVariation, EventBufferConfig, EventClass,
    Update, UpdateOptions,
};
use crate::outstation::session::core::OutstationCore;
use crate::outstation::session::core_harness::{read_input, request_frames};
use crate::outstation::session::state::ConfirmWaitInfo;
use crate::outstation::session::task::{OutstationSetup, OutstationTask};
use crate::outstation::traits::{
    ApplicationIin, BroadcastAction, BufferState, FreezeIndices, FreezeType, OperateType,
    OutstationApplication, PointIndices, PointType, RequestError, RestartDelay,
};
use crate::outstation::OutstationHandle;
use crate::phys::{PhysAddr, PhysLayer};
use crate::transport::real::header as transport;
use crate::transport::real::reader::ReceiveConfig;
use crate::transport::real::sequence::Sequence as TransportSequence;
use crate::transport::real::token::{Input, Output, Transmit};
use crate::transport::FragmentAddr;
use crate::util::clock::{MonotonicTime, Now};
use crate::util::end::EndReason;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::test_support::{poll_once, watchdog, NullApplication, WallClockBound};

const OUTSTATION: EndpointAddress = EndpointAddress::raw(10);
const MASTER: EndpointAddress = EndpointAddress::raw(1);

struct TestClock(Cell<MonotonicTime>);

impl TestClock {
    fn new() -> Self {
        Self(Cell::new(MonotonicTime::from_elapsed(Duration::ZERO)))
    }

    fn advance(&self, delta: Duration) -> MonotonicTime {
        let next = self.0.get().saturating_add(delta);
        self.0.set(next);
        next
    }

    fn monotonic(&self) -> MonotonicTime {
        self.0.get()
    }

    // the outstation never reads the wall time
    fn now(&self) -> Now {
        Now {
            monotonic: self.monotonic(),
            wall: None,
        }
    }
}

fn frag_addr() -> FragmentAddr {
    FragmentAddr {
        link: MASTER,
        phys: PhysAddr::NONE,
    }
}

/// A request fragment, and the link addresses of the frames that carry it to the outstation
#[derive(Copy, Clone)]
struct Request<'a> {
    source: FragmentAddr,
    destination: EndpointAddress,
    data: &'a [u8],
}

fn input_fragment(data: &[u8]) -> Request<'_> {
    fragment_from(frag_addr(), data)
}

fn broadcast_fragment(data: &[u8], mode: BroadcastConfirmMode) -> Request<'_> {
    Request {
        source: frag_addr(),
        // a broadcast address goes on the wire like any other
        destination: EndpointAddress::raw(mode.address()),
        data,
    }
}

fn base_config() -> OutstationConfig {
    let mut config = OutstationConfig::new(OUTSTATION, MASTER);
    config.unsolicited = false;
    config.keep_alive = None;
    config.confirm_timeout = Timeout::from_secs(5).unwrap();
    config
}

fn new_db() -> DatabaseHandle {
    new_db_with(EventBufferConfig::all_types(10))
}

fn new_db_with(events: EventBufferConfig) -> DatabaseHandle {
    DatabaseHandle::from_owner(DatabaseOwner::new(DatabaseConfig::new(events)))
}

fn add_class_1_binary_event(db: &mut DatabaseHandle) {
    db.with_database_silent(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        db.update(
            0,
            &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
    });
}

#[derive(Debug, PartialEq, Eq)]
enum InfoEvent {
    RequestFromIdle(FunctionCode, u8),
    EnterSolWait(u8),
}

#[derive(Clone, Default)]
struct RecordingInfo(Arc<Mutex<Vec<InfoEvent>>>);

impl RecordingInfo {
    fn take(&self) -> Vec<InfoEvent> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl OutstationApplication for RecordingInfo {
    fn on_request_from_idle(&mut self, header: RequestHeader) {
        self.0.lock().unwrap().push(InfoEvent::RequestFromIdle(
            header.function,
            header.control.seq.value(),
        ));
    }

    fn on_solicited_confirm_wait(&mut self, ecsn: Sequence) {
        self.0
            .lock()
            .unwrap()
            .push(InfoEvent::EnterSolWait(ecsn.value()));
    }
}

/// Feed `request` to the core's read arm, which must yield it, at the time on `clock`
fn read_request<'a, A: OutstationApplication, D: DatabaseAccess>(
    core: &'a mut OutstationCore<A, D>,
    clock: &TestClock,
    request: Request<'_>,
) -> Input<'a, OutstationCore<A, D>> {
    let frames = request_frames(
        request.source.link,
        request.destination,
        &mut TransportSequence::default(),
        request.data,
    );
    read_input(core, clock.now(), &frames, request.source.phys).expect("the request")
}

/// Feed `request` to the core's read arm, and handle it in a single poll without a Tokio runtime
fn run_sync_input<A: OutstationApplication, D: DatabaseAccess>(
    core: &mut OutstationCore<A, D>,
    clock: &TestClock,
    request: Request<'_>,
) {
    let input = read_request(core, clock, request);
    let fut = pin!(input.handle(clock.now()));
    assert!(matches!(poll_once(fut), Poll::Ready(())));
}

/// Write every frame of the fragment the core sends next, returning the fragment
fn send_expect_fragment<A: OutstationApplication, D: DatabaseAccess>(
    core: &mut OutstationCore<A, D>,
    clock: &TestClock,
) -> Vec<u8> {
    let mut fragment = Vec::new();
    loop {
        let Output::Transmit(tx) = core.poll(clock.now()) else {
            panic!("expected staged fragment");
        };
        let (header, data) = response_segment(&tx);
        tx.written(clock.now());
        fragment.extend(data);
        if header.fin {
            return fragment;
        }
    }
}

/// The transport header and data of the frame a `Transmit` offers, which must carry a response
/// to the master
fn response_segment<A: OutstationApplication, D: DatabaseAccess>(
    tx: &Transmit<'_, OutstationCore<A, D>>,
) -> (transport::Header, Vec<u8>) {
    let frame = tx.bytes().bytes;
    assert_eq!(frame[4..6], MASTER.raw_value().to_le_bytes());
    test_data::user_data(frame).expect("unexpected link status")
}

/// The fragment a `Transmit` offers in a single frame, which must be a response to the master
fn outbound_fragment<A: OutstationApplication, D: DatabaseAccess>(
    tx: &Transmit<'_, OutstationCore<A, D>>,
) -> Vec<u8> {
    let (header, data) = response_segment(tx);
    assert!(header.fir && header.fin);
    data
}

// catches a `Transmit` that takes the staged response with it, so dropping it loses the response;
// confirm wait entered (and reported) before the write completes; and a `sent` that arms the
// confirm deadline from when the response was staged or polled instead of when it was sent
#[test]
fn dropping_transmit_keeps_the_response_staged_and_sent_arms_confirm_deadline() {
    let clock = TestClock::new();
    let config = base_config();
    let info = RecordingInfo::default();
    let mut db = new_db();
    add_class_1_binary_event(&mut db);

    let mut core = OutstationCore::new(
        &config,
        ReceiveConfig::stream(LinkConfig::test()),
        PhysAddr::NONE,
        db.clone(),
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        info.clone(),
        clock.monotonic(),
    );

    assert!(matches!(
        core.poll(clock.now()),
        Output::Wait { deadline: None, .. }
    ));

    // READ class 1 (g60v2, qualifier 0x06), seq 0 -> stages a response requiring confirm.
    let read_class_1 = [0xC0, 0x01, 60, 2, 0x06];
    run_sync_input(&mut core, &clock, input_fragment(&read_class_1));

    // Drop `Transmit` without calling `sent` (a write that never completed, without `reset`).
    let first = {
        let Output::Transmit(tx) = core.poll(clock.now()) else {
            panic!("expected staged response");
        };
        outbound_fragment(&tx)
    };
    assert_eq!(&first[..4], &[0xE0, 0x81, 0x80, 0x00]);

    // Confirm wait was not entered, and the Class 1 event is still written into the response.
    assert_eq!(core.confirm_wait_info(), None);
    assert_eq!(
        info.take(),
        vec![InfoEvent::RequestFromIdle(FunctionCode::Read, 0)]
    );
    assert!(
        !db.with_database_silent(|db| db.get_events_info())
            .unwritten_classes
            .class1
    );

    // The next `poll` offers the same response. Its write completes at `t2`, so `sent` arms the
    // deadline from `t2`.
    clock.advance(Duration::from_secs(1));
    let Output::Transmit(tx) = core.poll(clock.now()) else {
        panic!("expected the staged response again");
    };
    assert_eq!(outbound_fragment(&tx), first);
    let t2 = clock.advance(Duration::from_secs(1));
    tx.written(clock.now());

    assert_eq!(
        core.confirm_wait_info(),
        Some(ConfirmWaitInfo::Solicited(Sequence::new(0)))
    );
    assert_eq!(info.take(), vec![InfoEvent::EnterSolWait(0)]);

    let expected_deadline = t2.saturating_add(Duration::from_secs(5));
    assert!(
        matches!(core.poll(clock.now()), Output::Wait { deadline: Some(d), .. } if d == expected_deadline)
    );
}

/// The bytes and destination of the frame a `Transmit` offers
fn offered<A: OutstationApplication, D: DatabaseAccess>(
    tx: &Transmit<'_, OutstationCore<A, D>>,
) -> (Vec<u8>, PhysAddr) {
    let chunk = tx.bytes();
    (chunk.bytes.to_vec(), chunk.destination)
}

/// A database whose class 1 events fill a response of three frames
fn three_frames_of_events() -> DatabaseHandle {
    let db = new_db_with(EventBufferConfig::all_types(200));
    db.with_database_silent(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        for value in [true, false].into_iter().cycle().take(200) {
            let update = BinaryInput::new(value, Flags::ONLINE, Time::synchronized(0));
            db.update(0, &update, UpdateOptions::default());
        }
    });
    db
}

/// READ class 1 (g60v2, qualifier 0x06) with sequence 0
const READ_CLASS_1: [u8; 5] = [0xC0, 0x01, 60, 2, 0x06];

/// The UDP address of a peer on the local network, whose host part is `host`
fn udp_peer(host: u8) -> PhysAddr {
    PhysAddr::from(SocketAddr::from(([192, 168, 0, host], 20000)))
}

/// `data` as a fragment from `source`
fn fragment_from(source: FragmentAddr, data: &[u8]) -> Request<'_> {
    Request {
        source,
        destination: OUTSTATION,
        data,
    }
}

// catches a dropped `Transmit` whose frame is formatted again, taking another transport sequence
// number; frames that go where the core sends unsolicited responses rather than to the master
// whose request they answer; and a confirm wait entered, or its deadline armed, by a frame other
// than the last, or a `written` that reports the end of the transmission after another frame. No
// input can arrive between the frames: input comes only out of the read arm, which `poll` offers
// only once nothing is staged
#[test]
fn a_dropped_middle_frame_is_offered_again_and_only_the_last_frame_starts_the_confirm_wait() {
    let clock = TestClock::new();
    let info = RecordingInfo::default();
    let mut core = OutstationCore::new(
        &base_config(),
        ReceiveConfig::stream(LinkConfig::test()),
        PhysAddr::NONE,
        three_frames_of_events(),
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        info.clone(),
        clock.monotonic(),
    );

    // READ class 1 from a UDP master
    let master = FragmentAddr {
        link: MASTER,
        phys: udp_peer(2),
    };
    run_sync_input(&mut core, &clock, fragment_from(master, &READ_CLASS_1));
    assert_eq!(
        info.take(),
        vec![InfoEvent::RequestFromIdle(FunctionCode::Read, 0)]
    );

    let Output::Transmit(tx) = core.poll(clock.now()) else {
        panic!("expected the first frame");
    };
    let first = offered(&tx);
    assert!(tx.written(clock.now()).is_some());

    // the write of the middle frame doesn't complete
    let middle = {
        let Output::Transmit(tx) = core.poll(clock.now()) else {
            panic!("expected the middle frame");
        };
        offered(&tx)
    };
    clock.advance(Duration::from_secs(1));
    let Output::Transmit(tx) = core.poll(clock.now()) else {
        panic!("expected the middle frame again");
    };
    assert_eq!(offered(&tx), middle);
    assert!(tx.written(clock.now()).is_some());

    let Output::Transmit(tx) = core.poll(clock.now()) else {
        panic!("expected the last frame");
    };
    let last = offered(&tx);
    assert_eq!(info.take(), vec![]);
    let written = clock.advance(Duration::from_secs(1));
    assert!(tx.written(clock.now()).is_none());
    assert_eq!(info.take(), vec![InfoEvent::EnterSolWait(0)]);

    // FIR with sequence 0, sequence 1, FIN with sequence 2
    assert_eq!([first.0[10], middle.0[10], last.0[10]], [0x40, 0x01, 0x82]);
    assert_eq!([first.1, middle.1, last.1], [master.phys; 3]);
    let Output::Wait { deadline, .. } = core.poll(clock.now()) else {
        panic!("expected the confirm wait");
    };
    assert_eq!(
        deadline,
        Some(written.saturating_add(Duration::from_secs(5)))
    );
}

// catches frames of a solicited response that go where the core sends unsolicited responses rather
// than to the master whose request they answer
#[test]
fn every_frame_of_a_solicited_response_goes_to_the_master_that_asked() {
    let clock = TestClock::new();
    let mut config = base_config();
    config.respond_to_any_master = true;
    let mut core = OutstationCore::new(
        &config,
        ReceiveConfig::stream(LinkConfig::test()),
        PhysAddr::NONE,
        three_frames_of_events(),
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        NullApplication,
        clock.monotonic(),
    );
    let asked = FragmentAddr {
        link: EndpointAddress::raw(5),
        phys: udp_peer(2),
    };
    run_sync_input(&mut core, &clock, fragment_from(asked, &READ_CLASS_1));

    let to_asked = (asked.link.raw_value().to_le_bytes().to_vec(), asked.phys);
    // three offers, so a response that restarts fails here instead of running on
    for continues in [true, true, false] {
        let Output::Transmit(tx) = core.poll(clock.now()) else {
            panic!("expected the next frame");
        };
        let (frame, phys) = offered(&tx);
        assert_eq!((frame[4..6].to_vec(), phys), to_asked);
        assert_eq!(tx.written(clock.now()).is_some(), continues);
    }
}

// catches a `begin_session` that doesn't reset first, so a transmission half written in one session
// continues in the next with its old transport sequence; one that keeps the earlier master; and a
// destination that loses the remote the core was built with
#[test]
fn begin_session_drops_a_half_written_transmission_and_starts_with_the_new_master() {
    let _bound = WallClockBound::new();
    let clock = TestClock::new();
    let mut config = base_config();
    config.unsolicited = true;
    let remote = udp_peer(4);
    let mut core = OutstationCore::new(
        &config,
        ReceiveConfig::stream(LinkConfig::test()),
        remote,
        three_frames_of_events(),
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        NullApplication,
        clock.monotonic(),
    );

    // a READ from a UDP master waits behind the null unsolicited response, whose confirm times out,
    // so the null unsolicited response is due again; then the first frame of the response is
    // written
    assert_eq!(
        send_expect_fragment(&mut core, &clock),
        [0xF0, 0x82, 0x82, 0x00]
    );
    let master = FragmentAddr {
        link: MASTER,
        phys: udp_peer(2),
    };
    run_sync_input(&mut core, &clock, fragment_from(master, &READ_CLASS_1));
    clock.advance(Duration::from_secs(5));
    let Output::Transmit(tx) = core.poll(clock.now()) else {
        panic!("expected the first frame");
    };
    assert!(tx.written(clock.now()).is_some());

    let new_master = EndpointAddress::raw(2);
    core.begin_session(new_master);

    // the null unsolicited response to the new master, with the first transport sequence
    let Output::Transmit(tx) = core.poll(clock.now()) else {
        panic!("expected the null unsolicited response");
    };
    let (frame, destination) = offered(&tx);
    assert_eq!(frame[4..6], new_master.raw_value().to_le_bytes());
    assert_eq!(destination, remote);
    // FIR and FIN with transport sequence 0, then the application control with the next
    // unsolicited sequence and UNSOLICITED_RESPONSE
    assert_eq!(frame[10..13], [0xC0, 0xF1, 0x82]);
}

#[test]
fn multi_fragment_continuation_updates_confirm_wait() {
    let clock = TestClock::new();
    let mut config = base_config();
    config.solicited_buffer_size = BufferSize::min();

    let db = new_db_with(EventBufferConfig::all_types(40));
    db.with_database_silent(|db| {
        db.add(
            0,
            Some(EventClass::Class1),
            BinaryInputConfig {
                e_var: EventBinaryInputVariation::Group2Var2,
                ..BinaryInputConfig::default()
            },
        );
        for i in 0..35u64 {
            db.update(
                0,
                &BinaryInput::new(i % 2 == 0, Flags::ONLINE, Time::synchronized(i)),
                UpdateOptions::default(),
            );
        }
    });

    let mut core = OutstationCore::new(
        &config,
        ReceiveConfig::stream(LinkConfig::test()),
        PhysAddr::NONE,
        db,
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        NullApplication,
        clock.monotonic(),
    );

    // READ class 1 (seq 0) spans two fragments because 35 g2v2 events exceed 249 bytes.
    let read_class_1 = [0xC0, 0x01, 60, 2, 0x06];
    run_sync_input(&mut core, &clock, input_fragment(&read_class_1));
    let frag0 = send_expect_fragment(&mut core, &clock);
    assert_eq!(&frag0[..4], &[0xA0, 0x81, 0x82, 0x00]); // FIR=1, FIN=0, CON=1, seq=0, CLASS_1
    assert_eq!(
        core.confirm_wait_info(),
        Some(ConfirmWaitInfo::Solicited(Sequence::new(0)))
    );

    // Confirm fragment 0 -> stages continuation fragment 1 (seq 1, FIN=1, CON=1) with updated ecsn.
    run_sync_input(&mut core, &clock, input_fragment(&[0xC0, 0x00]));
    assert_eq!(
        core.confirm_wait_info(),
        Some(ConfirmWaitInfo::Solicited(Sequence::new(1)))
    );

    // No input can arrive while the continuation is staged: the read arm that yields input is
    // offered only once nothing is.
    let frag1 = send_expect_fragment(&mut core, &clock);
    assert_eq!(&frag1[..4], &[0x61, 0x81, 0x80, 0x00]); // FIR=0, FIN=1, CON=1, seq=1

    // A duplicate Confirm(0) must be ignored (ecsn is already 1), not double-confirming fragment 0.
    run_sync_input(&mut core, &clock, input_fragment(&[0xC0, 0x00]));
    assert_eq!(
        core.confirm_wait_info(),
        Some(ConfirmWaitInfo::Solicited(Sequence::new(1)))
    );

    // A repeat READ re-stages fragment 1 and keeps ecsn = 1 aligned with the published header.
    run_sync_input(&mut core, &clock, input_fragment(&read_class_1));
    let resent = send_expect_fragment(&mut core, &clock);
    assert_eq!(resent, frag1);
    assert_eq!(
        core.confirm_wait_info(),
        Some(ConfirmWaitInfo::Solicited(Sequence::new(1)))
    );
}

// also catches a session that reads another or an empty database instead of the one its owner
// lends: neither spans two fragments
#[test]
fn static_final_continuation_fragment_does_not_hold_confirm_wait() {
    let clock = TestClock::new();
    let mut config = base_config();
    config.solicited_buffer_size = BufferSize::min();

    let mut owner = DatabaseOwner::new(DatabaseConfig::new(EventBufferConfig::all_types(10)));
    owner.with_database(|db| {
        for idx in 0..60u16 {
            db.add(idx, None, AnalogInputConfig::default());
        }
    });

    let mut core = OutstationCore::new(
        &config,
        ReceiveConfig::stream(LinkConfig::test()),
        PhysAddr::NONE,
        owner,
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        NullApplication,
        clock.monotonic(),
    );

    // READ class 0 (60 g30v1 points = 300 bytes) spans two static-only fragments.
    run_sync_input(
        &mut core,
        &clock,
        input_fragment(&[0xC0, 0x01, 60, 1, 0x06]),
    );
    let frag0 = send_expect_fragment(&mut core, &clock);
    assert_eq!(&frag0[..4], &[0xA0, 0x81, 0x80, 0x00]); // FIR=1, FIN=0, CON=1, seq=0

    // Confirm fragment 0 -> stages final static fragment (FIR=0, FIN=1, CON=0, seq=1) with no wait.
    run_sync_input(&mut core, &clock, input_fragment(&[0xC0, 0x00]));
    assert_eq!(core.confirm_wait_info(), None);

    let frag1 = send_expect_fragment(&mut core, &clock);
    assert_eq!(&frag1[..4], &[0x41, 0x81, 0x80, 0x00]); // FIR=0, FIN=1, CON=0, seq=1
    assert_eq!(core.confirm_wait_info(), None);
    assert!(matches!(
        core.poll(clock.now()),
        Output::Wait { deadline: None, .. }
    ));
}

struct PendingAttrApp;

impl OutstationApplication for PendingAttrApp {
    async fn write_device_attr(&mut self, _attr: Attribute<'_>) -> bool {
        std::future::pending().await
    }
}

// Input comes only out of the read arm, which only a poll offers, so the next poll is where an
// abandoned input is recovered from
#[test]
fn dropped_in_flight_input_resets_core_and_db_on_next_poll() {
    let clock = TestClock::new();
    let mut config = base_config();
    config.unsolicited = true;
    let mut db = new_db();
    add_class_1_binary_event(&mut db);
    db.with_database_silent(|db| {
        db.define_attr(
            AttrProp::writable(),
            OwnedAttribute::new(
                AttrSet::Default,
                246,
                OwnedAttrValue::VisibleString("init".to_string()),
            ),
        )
        .unwrap();
    });

    let mut core = OutstationCore::new(
        &config,
        ReceiveConfig::stream(LinkConfig::test()),
        PhysAddr::NONE,
        db.clone(),
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        PendingAttrApp,
        clock.monotonic(),
    );

    // Complete NULL unsolicited, enable Class 1 unsolicited, and enter UnsolConfirmWait(1)
    // with the Class 1 event in the Written state (`!unwritten_classes.class1`).
    let null_unsol = send_expect_fragment(&mut core, &clock);
    assert_eq!(null_unsol, [0xF0, 0x82, 0x82, 0x00]);
    run_sync_input(&mut core, &clock, input_fragment(&[0xD0, 0x00]));

    // ENABLE_UNSOLICITED class 1 (g60v2, qualifier 0x06), seq 0.
    run_sync_input(
        &mut core,
        &clock,
        input_fragment(&[0xC0, 0x14, 60, 2, 0x06]),
    );
    let enable_resp = send_expect_fragment(&mut core, &clock);
    assert_eq!(enable_resp, [0xC0, 0x81, 0x82, 0x00]);

    // Unsolicited event response (seq 1) moves the Class 1 event out of unwritten.
    let event_unsol = send_expect_fragment(&mut core, &clock);
    assert_eq!(&event_unsol[..4], &[0xF1, 0x82, 0x80, 0x00]);
    assert_eq!(
        core.confirm_wait_info(),
        Some(ConfirmWaitInfo::Unsolicited(Sequence::new(1)))
    );
    assert!(
        !db.with_database_silent(|db| db.get_events_info())
            .unwritten_classes
            .class1
    );

    // Start a WRITE g0v246 ("hi") during UnsolConfirmWait that suspends in `write_device_attr`,
    // then drop the future mid-await.
    let write_attr = [0xC1, 0x02, 0, 246, 0x00, 0x00, 0x00, 0x01, 2, b'h', b'i'];
    {
        let input = read_request(&mut core, &clock, input_fragment(&write_attr));
        let fut = pin!(input.handle(clock.now()));
        assert!(matches!(poll_once(fut), Poll::Pending));
    }

    // Before recovery runs: DB still holds the unconfirmed event as Written (not yet reset),
    // and `phase` is `InFlight` (`confirm_wait_info()` is `None`).
    assert!(
        !db.with_database_silent(|db| db.get_events_info())
            .unwritten_classes
            .class1
    );
    assert_eq!(core.confirm_wait_info(), None);

    // `poll` recovers, resets DB (restoring the Class 1 event), and stages a fresh
    // unsolicited response carrying the restored event (seq 2).
    let expected_event_payload = [2, 1, 0x28, 1, 0, 0, 0, 0x81];
    let recovered_unsol = send_expect_fragment(&mut core, &clock);
    assert_eq!(&recovered_unsol[..4], &[0xF2, 0x82, 0x80, 0x00]);
    assert_eq!(&recovered_unsol[4..], &expected_event_payload);
}

// ---------- Callback locking reentrancy test ----------

/// Every outside-the-lock callback calls `transaction` on a cloned `DatabaseHandle` and records
/// its name in `called`, proving none of them hold the DB mutex.
#[derive(Clone)]
struct ReentrantCallbacks {
    db: DatabaseHandle,
    called: Arc<Mutex<BTreeSet<&'static str>>>,
}

impl ReentrantCallbacks {
    fn new(db: DatabaseHandle, called: Arc<Mutex<BTreeSet<&'static str>>>) -> Self {
        Self { db, called }
    }

    fn touch_db(&self, name: &'static str) {
        // Acquiring the DB mutex here deadlocks if the outstation called this callback while
        // holding the database lock.
        self.db.transaction(|_| {});
        self.called.lock().unwrap().insert(name);
    }
}

impl OutstationApplication for ReentrantCallbacks {
    fn get_processing_delay_ms(&self) -> u16 {
        self.touch_db("get_processing_delay_ms");
        0
    }

    async fn write_absolute_time(&mut self, _time: Timestamp) -> Result<(), RequestError> {
        self.touch_db("write_absolute_time");
        Ok(())
    }

    fn get_application_iin(&self) -> ApplicationIin {
        self.touch_db("get_application_iin");
        ApplicationIin::default()
    }

    async fn cold_restart(&mut self) -> Option<RestartDelay> {
        self.touch_db("cold_restart");
        Some(RestartDelay::Milliseconds(10))
    }

    async fn warm_restart(&mut self) -> Option<RestartDelay> {
        self.touch_db("warm_restart");
        Some(RestartDelay::Milliseconds(10))
    }

    async fn freeze_counter(
        &mut self,
        _indices: FreezeIndices,
        _freeze_type: FreezeType,
        _database: &mut impl DatabaseAccess,
    ) -> Result<(), RequestError> {
        self.touch_db("freeze_counter");
        Ok(())
    }

    fn support_write_analog_dead_bands(&mut self) -> bool {
        self.touch_db("support_write_analog_dead_bands");
        true
    }

    fn begin_write_analog_dead_bands(&mut self) {
        self.touch_db("begin_write_analog_dead_bands");
    }

    fn write_analog_dead_band(&mut self, _index: u16, _dead_band: f64) {
        // Explicitly inside the DB lock; do not re-lock here.
        self.called.lock().unwrap().insert("write_analog_dead_band");
    }

    async fn end_write_analog_dead_bands(&mut self) {
        self.touch_db("end_write_analog_dead_bands");
    }

    fn support_assign_class(&mut self) -> bool {
        self.touch_db("support_assign_class");
        true
    }

    fn begin_assign_class(&mut self) {
        self.touch_db("begin_assign_class");
    }

    fn assign_class(
        &mut self,
        _point_type: PointType,
        _indices: PointIndices,
        _class: Option<EventClass>,
    ) {
        self.touch_db("assign_class");
    }

    async fn end_assign_class(&mut self) {
        self.touch_db("end_assign_class");
    }

    async fn write_device_attr(&mut self, _attr: Attribute<'_>) -> bool {
        self.touch_db("write_device_attr");
        true
    }

    fn begin_confirm(&mut self) {
        self.touch_db("begin_confirm");
    }

    fn event_cleared(&mut self, _id: u64) {
        // Explicitly inside the DB lock; do not re-lock here.
        self.called.lock().unwrap().insert("event_cleared");
    }

    async fn end_confirm(&mut self, _state: BufferState) {
        self.touch_db("end_confirm");
    }

    fn on_request_from_idle(&mut self, _header: RequestHeader) {
        self.touch_db("on_request_from_idle");
    }

    fn on_broadcast(&mut self, _function: FunctionCode, _action: BroadcastAction) {
        self.touch_db("on_broadcast");
    }

    fn on_solicited_confirm_wait(&mut self, _ecsn: Sequence) {
        self.touch_db("on_solicited_confirm_wait");
    }

    fn on_solicited_confirm_timeout(&mut self, _ecsn: Sequence) {
        self.touch_db("on_solicited_confirm_timeout");
    }

    fn on_solicited_confirmed(&mut self, _ecsn: Sequence) {
        self.touch_db("on_solicited_confirmed");
    }

    fn on_solicited_confirm_wait_new_request(&mut self) {
        self.touch_db("on_solicited_confirm_wait_new_request");
    }

    fn on_wrong_solicited_confirm_seq(&mut self, _ecsn: Sequence, _seq: Sequence) {
        self.touch_db("on_wrong_solicited_confirm_seq");
    }

    fn on_unexpected_confirm(&mut self, _unsolicited: bool, _seq: Sequence) {
        self.touch_db("on_unexpected_confirm");
    }

    fn on_unsolicited_confirm_wait(&mut self, _ecsn: Sequence) {
        self.touch_db("on_unsolicited_confirm_wait");
    }

    fn on_unsolicited_confirm_timeout(&mut self, _ecsn: Sequence, _retry: bool) {
        self.touch_db("on_unsolicited_confirm_timeout");
    }

    fn on_unsolicited_confirmed(&mut self, _ecsn: Sequence) {
        self.touch_db("on_unsolicited_confirmed");
    }

    fn on_restart_iin_cleared(&mut self) {
        self.touch_db("on_restart_iin_cleared");
    }

    fn begin_controls(&mut self) {
        self.touch_db("begin_controls");
    }

    async fn select_crob(
        &mut self,
        _control: Group12Var1,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.touch_db("select_crob");
        CommandStatus::Success
    }

    async fn operate_crob(
        &mut self,
        _control: Group12Var1,
        _index: u16,
        _op_type: OperateType,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.touch_db("operate_crob");
        CommandStatus::Success
    }

    async fn end_controls(&mut self, _database: &mut impl DatabaseAccess) {
        self.touch_db("end_controls");
    }
}

fn exchange_ok<A: OutstationApplication, D: DatabaseAccess>(
    core: &mut OutstationCore<A, D>,
    clock: &TestClock,
    req: &[u8],
) {
    run_sync_input(core, clock, input_fragment(req));
    let resp = send_expect_fragment(core, clock);
    assert!(
        resp.len() >= 4 && resp[3] == 0x00,
        "unexpected response or non-zero IIN2: {resp:02X?}"
    );
}

#[test]
fn outside_the_lock_callbacks_can_transact_on_database_handle_without_deadlock() {
    let clock = TestClock::new();
    let mut config = base_config();
    config.unsolicited = true;
    config.broadcast = true;
    config.confirm_timeout = Timeout::from_secs(2).unwrap();

    let db = new_db();
    db.with_database_silent(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        db.add(0, Some(EventClass::Class1), CounterConfig::default());
        db.add(0, Some(EventClass::Class1), AnalogInputConfig::default());
        db.define_attr(
            AttrProp::writable(),
            OwnedAttribute::new(
                AttrSet::Default,
                StringAttr::UserAssignedLocation.variation(),
                OwnedAttrValue::VisibleString("lab".to_string()),
            ),
        )
        .unwrap();
    });

    let called = Arc::new(Mutex::new(BTreeSet::new()));
    let callbacks = ReentrantCallbacks::new(db.clone(), called.clone());
    let mut core = OutstationCore::new(
        &config,
        ReceiveConfig::stream(LinkConfig::test()),
        PhysAddr::NONE,
        db.clone(),
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        callbacks,
        clock.monotonic(),
    );

    // 1. NULL unsolicited -> timeout -> second NULL -> confirm.
    assert_eq!(send_expect_fragment(&mut core, &clock)[1], 0x82);
    clock.advance(Duration::from_secs(2));
    assert_eq!(send_expect_fragment(&mut core, &clock)[1], 0x82);
    run_sync_input(&mut core, &clock, input_fragment(&[0xD1, 0x00]));

    // 2. DELAY_MEASURE, WRITE g50v1, COLD_RESTART, WARM_RESTART, IMMEDIATE_FREEZE.
    exchange_ok(&mut core, &clock, &[0xC0, 0x17]);
    exchange_ok(
        &mut core,
        &clock,
        &[0xC1, 0x02, 50, 1, 0x07, 0x01, 0, 0, 0, 0, 0, 0],
    );
    exchange_ok(&mut core, &clock, &[0xC2, 0x0D]);
    exchange_ok(&mut core, &clock, &[0xC3, 0x0E]);
    exchange_ok(&mut core, &clock, &[0xC4, 0x07, 20, 0, 0x06]);

    // 3. WRITE analog deadband g34v1, ASSIGN_CLASS, WRITE device attr, WRITE IIN1.7=0.
    exchange_ok(
        &mut core,
        &clock,
        &[0xC5, 0x02, 34, 1, 0x00, 0x00, 0x00, 5, 0],
    );
    exchange_ok(&mut core, &clock, &[0xC6, 0x16, 60, 2, 0x06, 1, 0, 0x06]);
    exchange_ok(
        &mut core,
        &clock,
        &[
            0xC7,
            0x02,
            0,
            StringAttr::UserAssignedLocation.variation(),
            0x00,
            0x00,
            0x00,
            0x01,
            2,
            b'o',
            b'k',
        ],
    );
    exchange_ok(&mut core, &clock, &[0xC8, 0x02, 80, 1, 0x00, 7, 7, 0]);

    // 4. SELECT + OPERATE g12v1.
    let crob = [12, 1, 0x17, 1, 0, 0x03, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut select_req = vec![0xC9, 0x03];
    select_req.extend_from_slice(&crob);
    exchange_ok(&mut core, &clock, &select_req);

    let mut operate_req = vec![0xCA, 0x04];
    operate_req.extend_from_slice(&crob);
    exchange_ok(&mut core, &clock, &operate_req);

    // 5. Broadcast RECORD_CURRENT_TIME.
    run_sync_input(
        &mut core,
        &clock,
        broadcast_fragment(&[0xCB, 0x18], BroadcastConfirmMode::NotRequired),
    );

    // 6. Class 1 event -> READ -> wrong seq, unexpected unsol confirm, expected confirm.
    db.transaction(|db| {
        db.update(
            0,
            &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
    });
    exchange_ok(&mut core, &clock, &[0xCC, 0x01, 60, 2, 0x06]);
    run_sync_input(&mut core, &clock, input_fragment(&[0xCD, 0x00]));
    run_sync_input(&mut core, &clock, input_fragment(&[0xDC, 0x00]));
    run_sync_input(&mut core, &clock, input_fragment(&[0xCC, 0x00]));

    // 7. Second event -> READ -> interrupt with new request -> READ -> confirm timeout.
    db.transaction(|db| {
        db.update(
            0,
            &BinaryInput::new(false, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
    });
    exchange_ok(&mut core, &clock, &[0xCD, 0x01, 60, 2, 0x06]);
    exchange_ok(&mut core, &clock, &[0xCE, 0x18]);
    exchange_ok(&mut core, &clock, &[0xCF, 0x01, 60, 2, 0x06]);
    clock.advance(Duration::from_secs(2));
    assert!(matches!(core.poll(clock.now()), Output::Wait { .. }));

    let expected: BTreeSet<&'static str> = [
        "get_processing_delay_ms",
        "write_absolute_time",
        "get_application_iin",
        "cold_restart",
        "warm_restart",
        "freeze_counter",
        "support_write_analog_dead_bands",
        "begin_write_analog_dead_bands",
        "write_analog_dead_band",
        "end_write_analog_dead_bands",
        "support_assign_class",
        "begin_assign_class",
        "assign_class",
        "end_assign_class",
        "write_device_attr",
        "begin_confirm",
        "event_cleared",
        "end_confirm",
        "on_request_from_idle",
        "on_broadcast",
        "on_solicited_confirm_wait",
        "on_solicited_confirm_timeout",
        "on_solicited_confirmed",
        "on_solicited_confirm_wait_new_request",
        "on_wrong_solicited_confirm_seq",
        "on_unexpected_confirm",
        "on_unsolicited_confirm_wait",
        "on_unsolicited_confirm_timeout",
        "on_unsolicited_confirmed",
        "on_restart_iin_cleared",
        "begin_controls",
        "select_crob",
        "operate_crob",
        "end_controls",
    ]
    .into_iter()
    .collect();

    assert_eq!(*called.lock().unwrap(), expected);
}

// ---------- OutstationTask stalled-write cancellation tests ----------

fn new_stalled_write_task() -> (
    OutstationTask<NullApplication>,
    OutstationHandle,
    PhysLayer,
    tokio::io::DuplexStream,
) {
    let mut config = OutstationConfig::new(OUTSTATION, MASTER);
    config.unsolicited = true;
    config.keep_alive = None;
    let database = DatabaseOwner::new(DatabaseConfig::new(EventBufferConfig::all_types(5)));
    let (setup, handle) = OutstationSetup::new(config, database, DecodeLevel::nothing());

    let task = OutstationTask::with_transport(
        Enabled::Yes,
        ReceiveConfig::stream(LinkConfig::test()),
        PhysAddr::NONE,
        setup,
        NullApplication,
    );

    // Duplex buffer smaller than a 17-byte NULL unsolicited link frame so the write stalls.
    let (stream, peer) = tokio::io::duplex(4);
    (task, handle, PhysLayer::duplex(stream), peer)
}

#[tokio::test(start_paused = true)]
async fn stalled_write_is_cancelled_immediately_by_run_until() {
    watchdog(async {
        let (mut task, _handle, mut phys, _peer) = new_stalled_write_task();
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<u32>();
        let driver = tokio::spawn(async move {
            let res = task.run_until(&mut phys, None, cancel_rx).await;
            (task, res)
        });

        // Let the task start writing the NULL unsolicited frame and block on the 4-byte duplex.
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!driver.is_finished());

        // Cancelling unblocks the stalled write immediately without waiting for the peer.
        cancel_tx.send(42).unwrap();
        let (mut task, res) = driver.await.unwrap();
        assert_eq!(res.unwrap(), Ok(42));

        // SessionTeardown reset the task cleanly so a new connection receives a fresh NULL frame.
        let (stream, mut peer) = tokio::io::duplex(64);
        let mut phys2 = PhysLayer::duplex(stream);
        let (cancel_tx2, cancel_rx2) = tokio::sync::oneshot::channel::<()>();
        let driver2 =
            tokio::spawn(async move { task.run_until(&mut phys2, None, cancel_rx2).await });

        let mut buf = [0u8; 17];
        tokio::io::AsyncReadExt::read_exact(&mut peer, &mut buf)
            .await
            .unwrap();
        assert_eq!(&buf[..2], &[0x05, 0x64]);
        cancel_tx2.send(()).unwrap();
        assert_eq!(driver2.await.unwrap().unwrap(), Ok(()));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn stalled_write_is_cancelled_immediately_by_shutdown_and_disable() {
    for expected in [StopReason::Shutdown, StopReason::Disable] {
        watchdog(async move {
            let (mut task, handle, mut phys, _peer) = new_stalled_write_task();
            let driver = tokio::spawn(async move { task.run(&mut phys, None).await });

            tokio::time::sleep(Duration::from_millis(10)).await;
            assert!(!driver.is_finished());

            match expected {
                StopReason::Shutdown => handle.shutdown(),
                StopReason::Disable => handle.disable().await.unwrap(),
            }

            let err = driver.await.unwrap();
            assert!(
                matches!(err, RunError::Stop(reason) if reason == expected),
                "expected {expected:?}, got {err:?}"
            );
        })
        .await;
    }
}

// ---------- generic application ----------

/// Records each CROB select, and never finishes an operate
#[derive(Clone, Default)]
struct StuckOperate {
    selects: Rc<Cell<usize>>,
}

impl OutstationApplication for StuckOperate {
    async fn select_crob(
        &mut self,
        _control: Group12Var1,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.selects.set(self.selects.get().saturating_add(1));
        CommandStatus::Success
    }

    async fn operate_crob(
        &mut self,
        _control: Group12Var1,
        _index: u16,
        _op_type: OperateType,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        std::future::pending().await
    }
}

/// a CROB at index 0
const CROB: [u8; 16] = [12, 1, 0x17, 1, 0, 0x03, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];

fn control_request(seq: u8, function: FunctionCode) -> Vec<u8> {
    let mut request = vec![0xC0 | seq, function.as_u8()];
    request.extend_from_slice(&CROB);
    request
}

// catches a core that keeps the repeat history when an operate is abandoned: the repeated SELECT
// would then be taken for a repeat, which gets no answer since the stored response is gone, and
// would never reach the application
#[test]
fn input_dropped_during_an_operate_clears_the_repeat_history() {
    let clock = TestClock::new();
    let app = StuckOperate::default();
    let mut core = OutstationCore::new(
        &base_config(),
        ReceiveConfig::stream(LinkConfig::test()),
        PhysAddr::NONE,
        new_db(),
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        app.clone(),
        clock.monotonic(),
    );

    let select = control_request(0, FunctionCode::Select);
    run_sync_input(&mut core, &clock, input_fragment(&select));
    assert_eq!(
        send_expect_fragment(&mut core, &clock)[..4],
        [0xC0, 0x81, 0x80, 0x00]
    );
    assert_eq!(app.selects.get(), 1);

    {
        let operate = control_request(1, FunctionCode::Operate);
        let input = read_request(&mut core, &clock, input_fragment(&operate));
        let fut = pin!(input.handle(clock.now()));
        assert!(poll_once(fut).is_pending());
    }

    run_sync_input(&mut core, &clock, input_fragment(&select));
    assert_eq!(app.selects.get(), 2);
}

// catches an abandoned session that leaves the database as it was: an event sent but not
// confirmed would stay written, so the session that replaces it wouldn't advertise it or send it
// again before a READ
#[test]
fn abandoning_a_session_re_arms_an_event_sent_but_not_confirmed() {
    let _bound = WallClockBound::new();
    let clock = TestClock::new();
    let mut db = new_db();
    add_class_1_binary_event(&mut db);
    let mut core = OutstationCore::new(
        &base_config(),
        ReceiveConfig::stream(LinkConfig::test()),
        PhysAddr::NONE,
        db.clone(),
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        NullApplication,
        clock.monotonic(),
    );
    let unwritten = |db: &mut DatabaseHandle| {
        db.with_database_silent(|db| db.get_events_info())
            .unwritten_classes
            .class1
    };
    // READ class 1 (g60v2, qualifier 0x06), whose response carries the event and awaits a confirm
    run_sync_input(
        &mut core,
        &clock,
        input_fragment(&[0xC0, 0x01, 60, 2, 0x06]),
    );
    send_expect_fragment(&mut core, &clock);
    assert_eq!(
        core.confirm_wait_info(),
        Some(ConfirmWaitInfo::Solicited(Sequence::new(0)))
    );
    assert!(!unwritten(&mut db));

    core.abandon();

    assert!(unwritten(&mut db));
}

// catches a session end that keeps a selection whose timeout hasn't started yet: the driver ends
// the session when a connection ends, which can come before the next poll starts the selection, so
// an OPERATE on the next connection would match it (and here run an operate that never finishes)
#[test]
fn a_session_end_right_after_a_select_ends_its_selection() {
    let clock = TestClock::new();
    let mut core = OutstationCore::new(
        &base_config(),
        ReceiveConfig::stream(LinkConfig::test()),
        PhysAddr::NONE,
        new_db(),
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        StuckOperate::default(),
        clock.monotonic(),
    );

    run_sync_input(
        &mut core,
        &clock,
        input_fragment(&control_request(0, FunctionCode::Select)),
    );
    core.end_session(EndReason::Disabled, clock.now());

    run_sync_input(
        &mut core,
        &clock,
        input_fragment(&control_request(1, FunctionCode::Operate)),
    );
    // the CROB echoed with status NO_SELECT (2)
    assert_eq!(
        send_expect_fragment(&mut core, &clock),
        [0xC1, 0x81, 0x80, 0x00, 12, 1, 0x17, 1, 0, 0x03, 1, 0, 0, 0, 0, 0, 0, 0, 0, 2]
    );
}

/// Neither `Send` nor `'static`: the core holds it without requiring either
struct LocalApplication<'a> {
    restarts: Rc<Cell<usize>>,
    log: &'a mut Vec<&'static str>,
}

impl OutstationApplication for LocalApplication<'_> {
    async fn cold_restart(&mut self) -> Option<RestartDelay> {
        self.restarts.set(self.restarts.get().saturating_add(1));
        self.log.push("cold restart");
        Some(RestartDelay::Seconds(1))
    }
}

// a build check: a `Send` or `'static` bound left on the core or on the application's futures
// stops this from compiling
#[test]
fn core_runs_a_borrowed_application_that_is_not_send() {
    let clock = TestClock::new();
    let mut log = Vec::new();
    let restarts = Rc::new(Cell::new(0));
    {
        let app = LocalApplication {
            restarts: restarts.clone(),
            log: &mut log,
        };
        let mut core = OutstationCore::new(
            &base_config(),
            ReceiveConfig::stream(LinkConfig::test()),
            PhysAddr::NONE,
            new_db(),
            DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
            app,
            clock.monotonic(),
        );
        run_sync_input(&mut core, &clock, input_fragment(&[0xC0, 0x0D]));
    }
    assert_eq!(restarts.get(), 1);
    assert_eq!(log, ["cold restart"]);
}

/// The most the future of `Input::handle` may take for an application whose callbacks are ready at
/// once, as the bindings' are: room for growth, but not for a buffer held across an await
const HANDLE_INPUT_FUTURE_BUDGET: usize = 2048;

#[test]
fn input_future_fits_its_budget() {
    let clock = TestClock::new();
    let mut core = OutstationCore::new(
        &base_config(),
        ReceiveConfig::stream(LinkConfig::test()),
        PhysAddr::NONE,
        new_db(),
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        NullApplication,
        clock.monotonic(),
    );
    let input = read_request(&mut core, &clock, input_fragment(&[0xC0, 0x01]));
    let fut = input.handle(clock.now());
    let size = std::mem::size_of_val(&fut);
    assert!(size <= HANDLE_INPUT_FUTURE_BUDGET, "{size} bytes");
}
