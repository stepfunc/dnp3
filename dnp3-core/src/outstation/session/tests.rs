// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Unit tests for [`Outstation`]'s sans-I/O contract (a dropped `Transmit` leaving its response
//! staged, in-flight drop recovery on an abandoned input, confirm-wait tracking, and callback
//! DB-lock reentrancy) and cancellable-write tests on [`OutstationTask`].

use crate::driver::token::commit;
use crate::driver::PhysAddr;
use crate::link::LinkErrorMode;
use crate::link::LinkReadMode;
use crate::outstation::database::Add;
use crate::outstation::database::AnalogInputConfig;
use crate::outstation::database::BinaryInputConfig;
use crate::outstation::database::Database;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::database::DatabaseConfig;
use crate::outstation::database::EventBinaryInputVariation;
use crate::outstation::database::EventBufferConfig;
use crate::outstation::database::EventClass;
use crate::outstation::database::Update;
use crate::outstation::database::UpdateOptions;
use crate::outstation::OutstationTransport;
use crate::util::test_support::poll_once;
use crate::util::test_support::NullApplication;
use crate::util::test_support::WallClockBound;
use alloc::rc::Rc;
use core::cell::Cell;
use core::net::SocketAddr;
use core::pin::pin;
use core::task::Poll;
use core::time::Duration;
use std::sync::{Arc, Mutex};

use crate::app::attr::{AttrProp, AttrSet, Attribute, OwnedAttrValue, OwnedAttribute};
use crate::app::control::{CommandStatus, Group12Var1};
use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::app::{BufferSize, FunctionCode, RequestHeader, Sequence, Timeout};
use crate::driver::token::{Action, Input, Transmit};
use crate::link::{test_data, EndpointAddress};
use crate::outstation::config::{ChannelConfig, OutstationConfig};
use crate::outstation::session::core::{Management, Outstation, Session};
use crate::outstation::session::core_harness::{read_input, request_frames};
use crate::outstation::session::state::ConfirmWaitInfo;
use crate::outstation::traits::{OperateType, OutstationApplication, RestartDelay};
use crate::outstation::OutstationSetup;
use crate::transport::header as transport;
use crate::transport::sequence::Sequence as TransportSequence;
use crate::transport::FragmentAddr;
use crate::util::clock::{MonotonicTime, Now};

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
        Now::new(self.monotonic(), None)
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

fn base_config() -> OutstationConfig {
    let mut config = OutstationConfig::new(OUTSTATION, MASTER);
    config.unsolicited = false;
    config.confirm_timeout = Timeout::from_secs(5).unwrap();
    config
}

/// A channel of the one outstation `config` describes, with no keep-alive, over `database`, whose
/// timers start at `now`
fn single<A: OutstationApplication, D: DatabaseAccess>(
    config: &OutstationConfig,
    transport: OutstationTransport,
    database: D,
    application: A,
    now: MonotonicTime,
) -> Outstation<A, D> {
    let mut setup = OutstationSetup::new();
    setup
        .add_outstation(*config, database, application)
        .unwrap();
    let channel = ChannelConfig::default().keep_alive(None);
    Outstation::new(&channel, setup, transport, now)
}

fn new_db() -> Database {
    new_db_with(EventBufferConfig::all_classes(10))
}

fn new_db_with(events: EventBufferConfig) -> Database {
    Database::new(DatabaseConfig::new(events))
}

fn add_class_1_binary_event(db: &mut Database) {
    db.with_database(|db| {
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
        core::mem::take(&mut *self.0.lock().unwrap())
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

/// Give the session's reads `request`, which it must hand over as input, at the time on `clock`
fn read_request<'a, A: OutstationApplication, D: DatabaseAccess>(
    session: &'a mut Session<'_, A, D>,
    clock: &TestClock,
    request: Request<'_>,
) -> Input<'a, Outstation<A, D>> {
    let frames = request_frames(
        request.source.link,
        request.destination,
        &mut TransportSequence::default(),
        request.data,
    );
    read_input(session, clock.now(), &frames, request.source.phys).expect("the request")
}

/// Give the session's reads `request`, and handle it in a single poll without a Tokio runtime
fn run_sync_input<A: OutstationApplication, D: DatabaseAccess>(
    session: &mut Session<'_, A, D>,
    clock: &TestClock,
    request: Request<'_>,
) {
    let input = read_request(session, clock, request);
    let fut = pin!(input.handle(clock.now()));
    assert!(matches!(poll_once(fut), Poll::Ready(())));
}

/// Write every frame of the fragment the session sends next, returning the fragment
fn send_expect_fragment<A: OutstationApplication, D: DatabaseAccess>(
    session: &mut Session<'_, A, D>,
    clock: &TestClock,
) -> Vec<u8> {
    let mut fragment = Vec::new();
    loop {
        let Action::Transmit { tx, .. } = session.poll(clock.now()) else {
            panic!("expected staged fragment");
        };
        let (header, data) = response_segment(&tx);
        commit(tx, clock.now());
        fragment.extend(data);
        if header.fin {
            return fragment;
        }
    }
}

/// The transport header and data of the frame a `Transmit` offers, which must carry a response
/// to the master
fn response_segment<A: OutstationApplication, D: DatabaseAccess>(
    tx: &Transmit<'_, Outstation<A, D>>,
) -> (transport::Header, Vec<u8>) {
    let frame = tx.chunk().bytes;
    assert_eq!(frame[4..6], MASTER.raw_value().to_le_bytes());
    test_data::user_data(frame).expect("unexpected link status")
}

/// The fragment a `Transmit` offers in a single frame, which must be a response to the master
fn outbound_fragment<A: OutstationApplication, D: DatabaseAccess>(
    tx: &Transmit<'_, Outstation<A, D>>,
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

    let mut core = single(
        &config,
        OutstationTransport::stream(LinkErrorMode::Close),
        db,
        info.clone(),
        clock.monotonic(),
    );
    let mut session = core.begin_session(None);

    assert!(matches!(
        session.poll(clock.now()),
        Action::Wait { deadline: None, .. }
    ));

    // READ class 1 (g60v2, qualifier 0x06), seq 0 -> stages a response requiring confirm.
    let read_class_1 = [0xC0, 0x01, 60, 2, 0x06];
    run_sync_input(&mut session, &clock, input_fragment(&read_class_1));

    // Drop `Transmit` without calling `sent` (a write that never completed, without `reset`).
    let first = {
        let Action::Transmit { tx, .. } = session.poll(clock.now()) else {
            panic!("expected staged response");
        };
        outbound_fragment(&tx)
    };
    assert_eq!(&first[..4], &[0xE0, 0x81, 0x80, 0x00]);

    // Confirm wait was not entered, and the Class 1 event is still written into the response.
    assert_eq!(session.confirm_wait_info(OUTSTATION), None);
    assert_eq!(
        info.take(),
        vec![InfoEvent::RequestFromIdle(FunctionCode::Read, 0)]
    );
    assert!(
        !session
            .manage()
            .database(OUTSTATION)
            .unwrap()
            .with_database(|db| db.get_events_info())
            .unwritten_classes
            .class1
    );

    // The next `poll` offers the same response. Its write completes at `t2`, so `sent` arms the
    // deadline from `t2`.
    clock.advance(Duration::from_secs(1));
    let Action::Transmit { tx, .. } = session.poll(clock.now()) else {
        panic!("expected the staged response again");
    };
    assert_eq!(outbound_fragment(&tx), first);
    let t2 = clock.advance(Duration::from_secs(1));
    commit(tx, clock.now());

    assert_eq!(
        session.confirm_wait_info(OUTSTATION),
        Some(ConfirmWaitInfo::Solicited(Sequence::new(0)))
    );
    assert_eq!(info.take(), vec![InfoEvent::EnterSolWait(0)]);

    let expected_deadline = t2.saturating_add(Duration::from_secs(5));
    assert!(
        matches!(session.poll(clock.now()), Action::Wait { deadline: Some(d), .. } if d == expected_deadline)
    );
}

/// The bytes and destination of the frame a `Transmit` offers
fn offered<A: OutstationApplication, D: DatabaseAccess>(
    tx: &Transmit<'_, Outstation<A, D>>,
) -> (Vec<u8>, PhysAddr) {
    let chunk = tx.chunk();
    (chunk.bytes.to_vec(), chunk.destination)
}

/// A database whose class 1 events fill a response of three frames
fn three_frames_of_events() -> Database {
    let mut db = new_db_with(EventBufferConfig::all_classes(200));
    db.with_database(|db| {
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
// input can arrive between the frames: input comes only out of a poll, which hands it over only
// once nothing is staged
#[test]
fn a_dropped_middle_frame_is_offered_again_and_only_the_last_frame_starts_the_confirm_wait() {
    let clock = TestClock::new();
    let info = RecordingInfo::default();
    let mut core = single(
        &base_config(),
        OutstationTransport::stream(LinkErrorMode::Close),
        three_frames_of_events(),
        info.clone(),
        clock.monotonic(),
    );
    let mut session = core.begin_session(None);

    // READ class 1 from a UDP master
    let master = FragmentAddr {
        link: MASTER,
        phys: udp_peer(2),
    };
    run_sync_input(&mut session, &clock, fragment_from(master, &READ_CLASS_1));
    assert_eq!(
        info.take(),
        vec![InfoEvent::RequestFromIdle(FunctionCode::Read, 0)]
    );

    let Action::Transmit { tx, .. } = session.poll(clock.now()) else {
        panic!("expected the first frame");
    };
    let first = offered(&tx);
    assert!(commit(tx, clock.now()).is_some());

    // the write of the middle frame doesn't complete
    let middle = {
        let Action::Transmit { tx, .. } = session.poll(clock.now()) else {
            panic!("expected the middle frame");
        };
        offered(&tx)
    };
    clock.advance(Duration::from_secs(1));
    let Action::Transmit { tx, .. } = session.poll(clock.now()) else {
        panic!("expected the middle frame again");
    };
    assert_eq!(offered(&tx), middle);
    assert!(commit(tx, clock.now()).is_some());

    let Action::Transmit { tx, .. } = session.poll(clock.now()) else {
        panic!("expected the last frame");
    };
    let last = offered(&tx);
    assert_eq!(info.take(), vec![]);
    let written = clock.advance(Duration::from_secs(1));
    assert!(commit(tx, clock.now()).is_none());
    assert_eq!(info.take(), vec![InfoEvent::EnterSolWait(0)]);

    // FIR with sequence 0, sequence 1, FIN with sequence 2
    assert_eq!([first.0[10], middle.0[10], last.0[10]], [0x40, 0x01, 0x82]);
    assert_eq!([first.1, middle.1, last.1], [master.phys; 3]);
    let Action::Wait { deadline, .. } = session.poll(clock.now()) else {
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
    let mut core = single(
        &config,
        OutstationTransport::stream(LinkErrorMode::Close),
        three_frames_of_events(),
        NullApplication,
        clock.monotonic(),
    );
    let mut session = core.begin_session(None);
    let asked = FragmentAddr {
        link: EndpointAddress::raw(5),
        phys: udp_peer(2),
    };
    run_sync_input(&mut session, &clock, fragment_from(asked, &READ_CLASS_1));

    let to_asked = (asked.link.raw_value().to_le_bytes().to_vec(), asked.phys);
    // three offers, so a response that restarts fails here instead of running on
    for continues in [true, true, false] {
        let Action::Transmit { tx, .. } = session.poll(clock.now()) else {
            panic!("expected the next frame");
        };
        let (frame, phys) = offered(&tx);
        assert_eq!((frame[4..6].to_vec(), phys), to_asked);
        assert_eq!(commit(tx, clock.now()).is_some(), continues);
    }
}

// catches a dropped session that doesn't end, or an end that doesn't reset, so a transmission half
// written in one session continues in the next with its old transport sequence; a `begin_session`
// that keeps the earlier master; and a destination that loses the remote the core was built with
#[test]
fn a_session_after_a_dropped_one_drops_its_half_written_transmission_and_has_the_new_master() {
    let _bound = WallClockBound::new();
    let clock = TestClock::new();
    let mut config = base_config();
    config.unsolicited = true;
    let remote = udp_peer(4);
    let socket = remote.socket_addr().unwrap();
    let mut core = single(
        &config,
        OutstationTransport::bound_udp(LinkReadMode::Stream, socket),
        three_frames_of_events(),
        NullApplication,
        clock.monotonic(),
    );
    let mut session = core.begin_session(None);

    // a READ from a UDP master waits behind the null unsolicited response, whose confirm times out,
    // so the null unsolicited response is due again; then the first frame of the response is
    // written
    assert_eq!(
        send_expect_fragment(&mut session, &clock),
        [0xF0, 0x82, 0x82, 0x00]
    );
    let master = FragmentAddr {
        link: MASTER,
        phys: udp_peer(2),
    };
    run_sync_input(&mut session, &clock, fragment_from(master, &READ_CLASS_1));
    clock.advance(Duration::from_secs(5));
    let Action::Transmit { tx, .. } = session.poll(clock.now()) else {
        panic!("expected the first frame");
    };
    assert!(commit(tx, clock.now()).is_some());

    let new_master = EndpointAddress::raw(2);
    drop(session);
    let mut session = core.begin_session(Some(new_master));

    // the null unsolicited response to the new master, with the first transport sequence
    let Action::Transmit { tx, .. } = session.poll(clock.now()) else {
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

    let mut db = new_db_with(EventBufferConfig::all_classes(40));
    db.with_database(|db| {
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

    let mut core = single(
        &config,
        OutstationTransport::stream(LinkErrorMode::Close),
        db,
        NullApplication,
        clock.monotonic(),
    );
    let mut session = core.begin_session(None);

    // READ class 1 (seq 0) spans two fragments because 35 g2v2 events exceed 249 bytes.
    let read_class_1 = [0xC0, 0x01, 60, 2, 0x06];
    run_sync_input(&mut session, &clock, input_fragment(&read_class_1));
    let frag0 = send_expect_fragment(&mut session, &clock);
    assert_eq!(&frag0[..4], &[0xA0, 0x81, 0x82, 0x00]); // FIR=1, FIN=0, CON=1, seq=0, CLASS_1
    assert_eq!(
        session.confirm_wait_info(OUTSTATION),
        Some(ConfirmWaitInfo::Solicited(Sequence::new(0)))
    );

    // Confirm fragment 0 -> stages continuation fragment 1 (seq 1, FIN=1, CON=1) with updated ecsn.
    run_sync_input(&mut session, &clock, input_fragment(&[0xC0, 0x00]));
    assert_eq!(
        session.confirm_wait_info(OUTSTATION),
        Some(ConfirmWaitInfo::Solicited(Sequence::new(1)))
    );

    // No input can arrive while the continuation is staged: a poll hands input over only once
    // nothing is.
    let frag1 = send_expect_fragment(&mut session, &clock);
    assert_eq!(&frag1[..4], &[0x61, 0x81, 0x80, 0x00]); // FIR=0, FIN=1, CON=1, seq=1

    // A duplicate Confirm(0) must be ignored (ecsn is already 1), not double-confirming fragment 0.
    run_sync_input(&mut session, &clock, input_fragment(&[0xC0, 0x00]));
    assert_eq!(
        session.confirm_wait_info(OUTSTATION),
        Some(ConfirmWaitInfo::Solicited(Sequence::new(1)))
    );

    // A repeat READ re-stages fragment 1 and keeps ecsn = 1 aligned with the published header.
    run_sync_input(&mut session, &clock, input_fragment(&read_class_1));
    let resent = send_expect_fragment(&mut session, &clock);
    assert_eq!(resent, frag1);
    assert_eq!(
        session.confirm_wait_info(OUTSTATION),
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

    let mut owner = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(10)));
    owner.with_database(|db| {
        for idx in 0..60u16 {
            db.add(idx, None, AnalogInputConfig::default());
        }
    });

    let mut core = single(
        &config,
        OutstationTransport::stream(LinkErrorMode::Close),
        owner,
        NullApplication,
        clock.monotonic(),
    );
    let mut session = core.begin_session(None);

    // READ class 0 (60 g30v1 points = 300 bytes) spans two static-only fragments.
    run_sync_input(
        &mut session,
        &clock,
        input_fragment(&[0xC0, 0x01, 60, 1, 0x06]),
    );
    let frag0 = send_expect_fragment(&mut session, &clock);
    assert_eq!(&frag0[..4], &[0xA0, 0x81, 0x80, 0x00]); // FIR=1, FIN=0, CON=1, seq=0

    // Confirm fragment 0 -> stages final static fragment (FIR=0, FIN=1, CON=0, seq=1) with no wait.
    run_sync_input(&mut session, &clock, input_fragment(&[0xC0, 0x00]));
    assert_eq!(session.confirm_wait_info(OUTSTATION), None);

    let frag1 = send_expect_fragment(&mut session, &clock);
    assert_eq!(&frag1[..4], &[0x41, 0x81, 0x80, 0x00]); // FIR=0, FIN=1, CON=0, seq=1
    assert_eq!(session.confirm_wait_info(OUTSTATION), None);
    assert!(matches!(
        session.poll(clock.now()),
        Action::Wait { deadline: None, .. }
    ));
}

struct PendingAttrApp;

impl OutstationApplication for PendingAttrApp {
    async fn write_device_attr(&mut self, _attr: Attribute<'_>) -> bool {
        core::future::pending().await
    }
}

// Input comes only out of a poll, so the next poll is where an abandoned input is recovered from
#[test]
fn dropped_in_flight_input_resets_core_and_db_on_next_poll() {
    let clock = TestClock::new();
    let mut config = base_config();
    config.unsolicited = true;
    let mut db = new_db();
    add_class_1_binary_event(&mut db);
    db.with_database(|db| {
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

    let mut core = single(
        &config,
        OutstationTransport::stream(LinkErrorMode::Close),
        db,
        PendingAttrApp,
        clock.monotonic(),
    );
    let mut session = core.begin_session(None);

    // Complete NULL unsolicited, enable Class 1 unsolicited, and enter UnsolConfirmWait(1)
    // with the Class 1 event in the Written state (`!unwritten_classes.class1`).
    let null_unsol = send_expect_fragment(&mut session, &clock);
    assert_eq!(null_unsol, [0xF0, 0x82, 0x82, 0x00]);
    run_sync_input(&mut session, &clock, input_fragment(&[0xD0, 0x00]));

    // ENABLE_UNSOLICITED class 1 (g60v2, qualifier 0x06), seq 0.
    run_sync_input(
        &mut session,
        &clock,
        input_fragment(&[0xC0, 0x14, 60, 2, 0x06]),
    );
    let enable_resp = send_expect_fragment(&mut session, &clock);
    assert_eq!(enable_resp, [0xC0, 0x81, 0x82, 0x00]);

    // Unsolicited event response (seq 1) moves the Class 1 event out of unwritten.
    let event_unsol = send_expect_fragment(&mut session, &clock);
    assert_eq!(&event_unsol[..4], &[0xF1, 0x82, 0x80, 0x00]);
    assert_eq!(
        session.confirm_wait_info(OUTSTATION),
        Some(ConfirmWaitInfo::Unsolicited(Sequence::new(1)))
    );
    assert!(
        !session
            .manage()
            .database(OUTSTATION)
            .unwrap()
            .with_database(|db| db.get_events_info())
            .unwritten_classes
            .class1
    );

    // Start a WRITE g0v246 ("hi") during UnsolConfirmWait that suspends in `write_device_attr`,
    // then drop the future mid-await.
    let write_attr = [0xC1, 0x02, 0, 246, 0x00, 0x00, 0x00, 0x01, 2, b'h', b'i'];
    {
        let input = read_request(&mut session, &clock, input_fragment(&write_attr));
        let fut = pin!(input.handle(clock.now()));
        assert!(matches!(poll_once(fut), Poll::Pending));
    }

    // Before recovery runs: DB still holds the unconfirmed event as Written (not yet reset),
    // and `phase` is `InFlight` (`confirm_wait_info()` is `None`).
    assert!(
        !session
            .manage()
            .database(OUTSTATION)
            .unwrap()
            .with_database(|db| db.get_events_info())
            .unwritten_classes
            .class1
    );
    assert_eq!(session.confirm_wait_info(OUTSTATION), None);

    // `poll` recovers, resets DB (restoring the Class 1 event), and stages a fresh
    // unsolicited response carrying the restored event (seq 2).
    let expected_event_payload = [2, 1, 0x28, 1, 0, 0, 0, 0x81];
    let recovered_unsol = send_expect_fragment(&mut session, &clock);
    assert_eq!(&recovered_unsol[..4], &[0xF2, 0x82, 0x80, 0x00]);
    assert_eq!(&recovered_unsol[4..], &expected_event_payload);
}

// catches a poll that decides whether it can hand input over before it recovers from a handler
// dropped in flight: of two requests read together, the second would stay held while the
// outstation, idle again, waits with no deadline
#[test]
fn a_request_read_with_one_whose_handler_was_dropped_is_handed_over_after_the_recovery() {
    let clock = TestClock::new();
    let mut db = new_db();
    db.with_database(|db| {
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
    let mut core = single(
        &base_config(),
        OutstationTransport::stream(LinkErrorMode::Close),
        db,
        PendingAttrApp,
        clock.monotonic(),
    );
    let mut session = core.begin_session(None);

    // a WRITE of g0v246 that suspends in `write_device_attr`, and a DELAY_MEASURE, in one read
    let write_attr = [0xC0, 0x02, 0, 246, 0x00, 0x00, 0x00, 0x01, 2, b'h', b'i'];
    let mut seq = TransportSequence::default();
    let frames = [
        request_frames(MASTER, OUTSTATION, &mut seq, &write_attr),
        request_frames(MASTER, OUTSTATION, &mut seq, &[0xC1, 0x17]),
    ]
    .concat();
    {
        let input = read_input(&mut session, clock.now(), &frames, PhysAddr::NONE)
            .expect("the first request");
        let fut = pin!(input.handle(clock.now()));
        assert!(matches!(poll_once(fut), Poll::Pending));
    }

    assert!(matches!(session.poll(clock.now()), Action::Input { .. }));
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
        core::future::pending().await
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
    let mut core = single(
        &base_config(),
        OutstationTransport::stream(LinkErrorMode::Close),
        new_db(),
        app.clone(),
        clock.monotonic(),
    );
    let mut session = core.begin_session(None);

    let select = control_request(0, FunctionCode::Select);
    run_sync_input(&mut session, &clock, input_fragment(&select));
    assert_eq!(
        send_expect_fragment(&mut session, &clock)[..4],
        [0xC0, 0x81, 0x80, 0x00]
    );
    assert_eq!(app.selects.get(), 1);

    {
        let operate = control_request(1, FunctionCode::Operate);
        let input = read_request(&mut session, &clock, input_fragment(&operate));
        let fut = pin!(input.handle(clock.now()));
        assert!(poll_once(fut).is_pending());
    }

    run_sync_input(&mut session, &clock, input_fragment(&select));
    assert_eq!(app.selects.get(), 2);
}

// catches a dropped session that leaves the database as it was, as one that doesn't end, or an end
// that doesn't re-arm the database, would: an event sent but not confirmed would stay written, so
// the session that replaces it wouldn't advertise it or send it again before a READ
#[test]
fn dropping_a_session_re_arms_an_event_sent_but_not_confirmed() {
    let _bound = WallClockBound::new();
    let clock = TestClock::new();
    let mut db = new_db();
    add_class_1_binary_event(&mut db);
    let mut core = single(
        &base_config(),
        OutstationTransport::stream(LinkErrorMode::Close),
        db,
        NullApplication,
        clock.monotonic(),
    );
    let mut session = core.begin_session(None);
    let unwritten = |manage: &mut Management<'_, NullApplication, Database>| {
        manage
            .database(OUTSTATION)
            .unwrap()
            .with_database(|db| db.get_events_info())
            .unwritten_classes
            .class1
    };
    // READ class 1 (g60v2, qualifier 0x06), whose response carries the event and awaits a confirm
    run_sync_input(
        &mut session,
        &clock,
        input_fragment(&[0xC0, 0x01, 60, 2, 0x06]),
    );
    send_expect_fragment(&mut session, &clock);
    assert_eq!(
        session.confirm_wait_info(OUTSTATION),
        Some(ConfirmWaitInfo::Solicited(Sequence::new(0)))
    );
    assert!(!unwritten(&mut session.manage()));

    drop(session);

    assert!(unwritten(&mut core.manage()));
}

// catches a session end that keeps a selection whose timeout hasn't started yet: the I/O loop drops
// the session when a connection ends, which can come before the next poll starts the selection, so
// an OPERATE on the next connection would match it (and here run an operate that never finishes)
#[test]
fn a_session_end_right_after_a_select_ends_its_selection() {
    let clock = TestClock::new();
    let mut core = single(
        &base_config(),
        OutstationTransport::stream(LinkErrorMode::Close),
        new_db(),
        StuckOperate::default(),
        clock.monotonic(),
    );
    let mut session = core.begin_session(None);

    run_sync_input(
        &mut session,
        &clock,
        input_fragment(&control_request(0, FunctionCode::Select)),
    );
    drop(session);
    let mut session = core.begin_session(None);

    run_sync_input(
        &mut session,
        &clock,
        input_fragment(&control_request(1, FunctionCode::Operate)),
    );
    // the CROB echoed with status NO_SELECT (2)
    assert_eq!(
        send_expect_fragment(&mut session, &clock),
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
        let mut core = single(
            &base_config(),
            OutstationTransport::stream(LinkErrorMode::Close),
            new_db(),
            app,
            clock.monotonic(),
        );
        let mut session = core.begin_session(None);
        run_sync_input(&mut session, &clock, input_fragment(&[0xC0, 0x0D]));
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
    let mut core = single(
        &base_config(),
        OutstationTransport::stream(LinkErrorMode::Close),
        new_db(),
        NullApplication,
        clock.monotonic(),
    );
    let mut session = core.begin_session(None);
    let input = read_request(&mut session, &clock, input_fragment(&[0xC0, 0x01]));
    let fut = input.handle(clock.now());
    let size = core::mem::size_of_val(&fut);
    assert!(size <= HANDLE_INPUT_FUTURE_BUDGET, "{size} bytes");
}
