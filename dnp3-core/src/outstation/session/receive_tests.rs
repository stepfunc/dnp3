// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Tests of what the outstation's core does with what it receives: how a link-layer reply goes on
//! the wire ahead of everything else, how input it holds goes ahead of its timers, and what the
//! core forgets when a session ends.

use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::driver::PhysAddr;
use crate::link::LinkErrorMode;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::database::Update;
use crate::outstation::database::UpdateOptions;
use crate::outstation::session::core_harness::read_input;
use crate::outstation::session::core_harness::request_frames;
use crate::outstation::{OutstationSetup, OutstationTransport};
use crate::transport::header as transport;
use crate::transport::sequence::Sequence;
use crate::util::test_support::fill;
use crate::util::test_support::poll_once;
use crate::util::test_support::NullApplication;
use crate::util::test_support::WallClockBound;
use std::net::SocketAddr;
use std::pin::pin;
use std::time::Duration;

use crate::app::Period;
use crate::driver::token::Action;
use crate::link::header::{ControlField, Header};
use crate::link::{test_data, EndpointAddress, LinkReadMode};
use crate::outstation::config::{ChannelConfig, OutstationConfig};
use crate::outstation::database::{
    Add, BinaryInputConfig, Database, DatabaseConfig, EventBufferConfig, EventClass,
};
use crate::outstation::session::core::{Outstation, Session};
use crate::util::clock::{MonotonicTime, Now};

const OUTSTATION: EndpointAddress = EndpointAddress::raw(10);
const MASTER: EndpointAddress = EndpointAddress::raw(1);

// link control fields without the DIR bit: the function code with the PRM bit, and the FCB and
// FCV bits where named
const CONFIRMED_USER_DATA: u8 = 0x53;
const RESET_LINK_STATES: u8 = 0x40;
const REQUEST_LINK_STATUS: u8 = 0x49;
const LINK_STATUS: u8 = 0x0B;
const FCB: u8 = 0x20;

/// DELAY_MEASURE with sequence 0, short enough for its frame to fit the smallest duplex the tests
/// use, and the response to it, with IIN1.7 (device restart) and a delay of 0 ms
const REQUEST: [u8; 2] = [0xC0, 0x17];

/// The link header of a frame from the master to the outstation with link control `control`
fn master_header(control: u8) -> Header {
    Header::new(
        ControlField::from(0x80 | control),
        OUTSTATION.wrap(),
        MASTER.wrap(),
    )
}

/// A frame from the master without user data
fn from_master(control: u8) -> Vec<u8> {
    test_data::header_only(master_header(control))
}

/// A frame from the master carrying one segment of a fragment
fn segment(control: u8, fir: bool, fin: bool, seq: u8, data: &[u8]) -> Vec<u8> {
    test_data::data_frame(
        master_header(control),
        test_data::segment(fir, fin, seq),
        data,
    )
}

/// Confirmed user data whose FCB is `fcb`, carrying `fragment` in one segment
fn confirmed(fcb: bool, fragment: &[u8]) -> Vec<u8> {
    let control = if fcb {
        CONFIRMED_USER_DATA | FCB
    } else {
        CONFIRMED_USER_DATA
    };
    segment(control, true, true, 0, fragment)
}

/// A link-layer reply from the outstation to the master
fn reply(control: u8) -> Vec<u8> {
    test_data::header_only(Header::new(
        ControlField::from(control),
        MASTER.wrap(),
        OUTSTATION.wrap(),
    ))
}

/// `elapsed` after the core started, as the core sees it
fn at(elapsed: Duration) -> Now {
    Now::new(MonotonicTime::from_elapsed(elapsed), None)
}

/// A session of the tests' core
type TestSession<'a> = Session<'a, NullApplication, Database>;

fn base_config() -> OutstationConfig {
    let mut config = OutstationConfig::new(OUTSTATION).master_address(MASTER);
    config.support_unsolicited = false;
    config.session.confirm_timeout = Period::from_secs(5);
    config
}

/// A stream that closes on a malformed frame
const STREAM: OutstationTransport = OutstationTransport::stream(LinkErrorMode::Close);

/// A channel of one outstation with no keep-alive, whose binary input 0 has class 1 events, with no
/// session yet
fn new_core(
    config: &OutstationConfig,
    transport: OutstationTransport,
) -> Outstation<NullApplication, Database> {
    let mut db = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(10)));
    db.with_database(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    });
    let setup = OutstationSetup::single(*config, db, NullApplication);
    let channel = ChannelConfig::default().keep_alive(None);
    Outstation::new(&channel, setup, transport, at(Duration::ZERO).monotonic)
}

/// The transport header and data of every frame of the transmission the session offers at `now`,
/// written at `now`, with the destination of each
fn transmission(session: &mut TestSession<'_>, now: Now) -> Vec<(Vec<u8>, PhysAddr)> {
    let Action::Transmit { tx, .. } = session.poll(now) else {
        panic!("expected a transmission");
    };
    let mut frames = Vec::new();
    let mut next = Some(tx);
    while let Some(tx) = next {
        let chunk = tx.chunk();
        frames.push((chunk.bytes.to_vec(), chunk.destination));
        next = tx.written(now);
    }
    frames
}

/// The fragment the session transmits next at `now`, in a single frame
fn response(session: &mut TestSession<'_>, now: Now) -> Vec<u8> {
    let frames = transmission(session, now);
    assert_eq!(frames.len(), 1);
    let (header, data) = test_data::user_data(&frames[0].0).expect("a response");
    assert!(header.fir && header.fin);
    data
}

/// Read `bytes` from `source` into the session at `now`, while it has nothing else to do, without
/// polling it afterwards
fn buffer(session: &mut TestSession<'_>, now: Now, bytes: &[u8], source: PhysAddr) {
    let Action::Wait { read, .. } = session.poll(now) else {
        panic!("expected a read");
    };
    assert_eq!(fill(read, bytes, source), bytes.len());
}

/// The link-layer reply the session offers at `now` and where it goes, written if `write` says so
fn owed_reply(session: &mut TestSession<'_>, now: Now, write: bool) -> (Vec<u8>, PhysAddr) {
    let Action::Transmit { tx, .. } = session.poll(now) else {
        panic!("expected a reply");
    };
    let chunk = tx.chunk();
    let reply = (chunk.bytes.to_vec(), chunk.destination);
    if write {
        assert!(tx.written(now).is_none());
    }
    reply
}

/// Handle the input the session holds at `now`
fn handle_input(session: &mut TestSession<'_>, now: Now) {
    let Action::Input { input, .. } = session.poll(now) else {
        panic!("expected input");
    };
    assert!(poll_once(pin!(input.handle(now))).is_ready());
}

/// Give the session's reads `request` from the master at `source` at `now`, and handle it
fn run_request(session: &mut TestSession<'_>, now: Now, source: PhysAddr, request: &[u8]) {
    let frames = request_frames(MASTER, OUTSTATION, &mut Sequence::default(), request);
    let input = read_input(session, now, &frames, source).expect("the request");
    assert!(poll_once(pin!(input.handle(now))).is_ready());
}

/// A core configured for unsolicited responses, receiving as `transport` says, with no session yet
fn unsolicited_core(transport: OutstationTransport) -> Outstation<NullApplication, Database> {
    let mut config = base_config();
    config.support_unsolicited = true;
    new_core(&config, transport)
}

/// A session of `core`, built by [`unsolicited_core`] with `remote` as its remote, which had its
/// null unsolicited response confirmed and unsolicited responses enabled by the master at
/// `remote`, and then sent binary input 0's event in an unsolicited response at `now`, whose
/// transport header and data it returns, and which waits for its confirm
fn awaiting_unsolicited_confirm(
    core: &mut Outstation<NullApplication, Database>,
    remote: PhysAddr,
    now: Now,
) -> (TestSession<'_>, (transport::Header, Vec<u8>)) {
    let mut session = core.begin_session(None);
    let master = remote;
    assert_eq!(response(&mut session, now), [0xF0, 0x82, 0x80, 0x00]);
    run_request(&mut session, now, master, &[0xD0, 0x00]);
    // ENABLE_UNSOLICITED for class 1
    run_request(&mut session, now, master, &[0xC0, 0x14, 60, 2, 0x06]);
    assert_eq!(response(&mut session, now), [0xC0, 0x81, 0x80, 0x00]);
    session
        .manage()
        .database(OUTSTATION)
        .unwrap()
        .with_database(|db| {
            db.update(
                0,
                &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
                UpdateOptions::default(),
            );
        });
    let frames = transmission(&mut session, now);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].1, remote);
    let unsolicited = test_data::user_data(&frames[0].0).expect("a response");
    // UNSOLICITED_RESPONSE with sequence 1, waiting for its confirm
    assert_eq!(unsolicited.1[..2], [0xF1, 0x82]);
    (session, unsolicited)
}

/// The deadline of a confirm awaited since the core started
const CONFIRM_DEADLINE: Option<MonotonicTime> =
    Some(MonotonicTime::from_elapsed(Duration::from_secs(5)));

// catches a poll that runs its timers while a link-layer reply is owed, which would stage the
// retry, and take its transport sequence number, before the reply is written; a reply lost when
// its token is dropped; and the input the reply's frame carried handled after the retry
#[test]
fn nothing_runs_while_a_reply_is_owed_and_its_input_follows_it() {
    let _bound = WallClockBound::new();
    let start = at(Duration::ZERO);
    let mut core = unsolicited_core(STREAM);
    let (mut session, unsolicited) = awaiting_unsolicited_confirm(&mut core, PhysAddr::NONE, start);
    let (_, seq) = session.formatting();

    // a link status request, whose reply isn't written before the confirm times out
    buffer(
        &mut session,
        start,
        &from_master(REQUEST_LINK_STATUS),
        PhysAddr::NONE,
    );
    let status = reply(LINK_STATUS);
    assert_eq!(
        owed_reply(&mut session, start, false),
        (status.clone(), PhysAddr::NONE)
    );
    // offered again, with nothing run: no retry is staged
    let late = at(Duration::from_secs(5));
    assert_eq!(
        owed_reply(&mut session, late, true),
        (status, PhysAddr::NONE)
    );
    assert_eq!(session.formatting(), (None, seq));
    handle_input(&mut session, late);

    // then the retry, with the next sequence number
    let frames = transmission(&mut session, late);
    assert_eq!(frames.len(), 1);
    let (header, data) = test_data::user_data(&frames[0].0).expect("a response");
    assert_eq!(data, unsolicited.1);
    assert_eq!(
        header.to_u8(),
        transport::Header::new(true, true, Sequence::new(unsolicited.0.seq.next())).to_u8()
    );
}

/// DELAY_MEASURE with sequence 1, which the core answers while it waits for an unsolicited
/// confirm
const DELAY_MEASURE: [u8; 2] = [0xC1, 0x17];

// catches a poll that hands over the input before the replies it held up, or loses it; a
// reply that takes a transport sequence number, or a retry that doesn't take the next one; a
// reply whose write starts a timer; and a retry staged before the confirm times out, ahead of
// the response to a request already received
#[test]
fn a_reply_is_followed_by_its_input_and_the_retry_comes_at_the_next_poll() {
    let _bound = WallClockBound::new();
    let start = at(Duration::ZERO);
    let mut core = unsolicited_core(STREAM);
    let (mut session, unsolicited) = awaiting_unsolicited_confirm(&mut core, PhysAddr::NONE, start);

    // DELAY_MEASURE in confirmed user data, which the core ACKs, then hands over
    let frames = [
        from_master(RESET_LINK_STATES),
        confirmed(true, &DELAY_MEASURE),
    ]
    .concat();
    buffer(&mut session, start, &frames, PhysAddr::NONE);
    let now = at(Duration::from_secs(1));
    let ack = (reply(0x00), PhysAddr::NONE);
    assert_eq!(owed_reply(&mut session, now, true), ack);
    assert_eq!(owed_reply(&mut session, now, true), ack);
    handle_input(&mut session, now);

    // the response, before the confirm times out
    let after_unsolicited = Sequence::new(unsolicited.0.seq.next());
    let frames = transmission(&mut session, now);
    assert_eq!(frames.len(), 1);
    let (response_header, response) = test_data::user_data(&frames[0].0).expect("a response");
    assert_eq!(response[..2], [0xC1, 0x81]);
    assert_eq!(
        response_header.to_u8(),
        transport::Header::new(true, true, after_unsolicited).to_u8()
    );
    let Action::Wait { deadline, .. } = session.poll(now) else {
        panic!("expected the confirm wait");
    };
    assert_eq!(deadline, CONFIRM_DEADLINE);

    // then the retry, at the poll after the confirm times out, with the next sequence number
    let frames = transmission(&mut session, at(Duration::from_secs(5)));
    assert_eq!(frames.len(), 1);
    let (header, data) = test_data::user_data(&frames[0].0).expect("a response");
    assert_eq!(data, unsolicited.1);
    assert_eq!(
        header.to_u8(),
        transport::Header::new(true, true, Sequence::new(after_unsolicited.next())).to_u8()
    );
}

/// READ of class 1 with sequence `seq`
fn read_class_1(seq: u8) -> [u8; 5] {
    [0xC0 | seq, 0x01, 60, 2, 0x06]
}

// catches a poll that runs the confirm timeout before it hands over a confirm the core already
// holds: one that arrived in time, in a frame whose ACK took until after the timeout to write,
// would be ignored, and the events it confirmed sent again
#[test]
fn a_confirm_held_behind_its_ack_is_accepted_though_its_timeout_passed() {
    let _bound = WallClockBound::new();
    let start = at(Duration::ZERO);
    let mut core = new_core(&base_config(), STREAM);
    let mut session = core.begin_session(None);
    session
        .manage()
        .database(OUTSTATION)
        .unwrap()
        .with_database(|db| {
            db.update(
                0,
                &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
                UpdateOptions::default(),
            );
        });
    run_request(&mut session, start, PhysAddr::NONE, &read_class_1(0));
    // FIR, FIN and CON, with the event
    let sent = response(&mut session, start);
    assert_eq!(sent[0], 0xE0);
    assert!(sent.len() > 4);

    // the confirm arrives in time, in confirmed user data after a link reset
    let frames = [
        from_master(RESET_LINK_STATES),
        confirmed(true, &[0xC0, 0x00]),
    ]
    .concat();
    buffer(&mut session, start, &frames, PhysAddr::NONE);
    let now = at(Duration::from_secs(1));
    let ack = reply(0x00);
    assert_eq!(
        owed_reply(&mut session, now, true),
        (ack.clone(), PhysAddr::NONE)
    );
    // its ACK is written a second after the confirm's timeout
    assert_eq!(
        owed_reply(&mut session, now, false),
        (ack.clone(), PhysAddr::NONE)
    );
    let late = at(Duration::from_secs(6));
    assert_eq!(owed_reply(&mut session, late, true), (ack, PhysAddr::NONE));
    handle_input(&mut session, late);

    // the event was confirmed: the next READ has none, so its response asks for no confirm
    let frames = request_frames(MASTER, OUTSTATION, &mut Sequence::new(1), &read_class_1(1));
    let input = read_input(&mut session, late, &frames, PhysAddr::NONE).expect("the request");
    assert!(poll_once(pin!(input.handle(late))).is_ready());
    assert_eq!(response(&mut session, late)[0], 0xC1);
}

// catches a poll that runs the confirm timeout before it has the receive side process what was
// read: a confirm read in time, with the poll after the read coming once the timeout passed,
// would be ignored, and the events it confirmed sent again
#[test]
fn a_confirm_read_before_its_timeout_is_accepted_by_a_poll_that_comes_after_it() {
    let _bound = WallClockBound::new();
    let start = at(Duration::ZERO);
    let mut core = new_core(&base_config(), STREAM);
    let mut session = core.begin_session(None);
    session
        .manage()
        .database(OUTSTATION)
        .unwrap()
        .with_database(|db| {
            db.update(
                0,
                &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
                UpdateOptions::default(),
            );
        });
    run_request(&mut session, start, PhysAddr::NONE, &read_class_1(0));
    // FIR, FIN and CON, with the event, whose confirm times out at 5 s
    assert_eq!(response(&mut session, start)[0], 0xE0);

    let confirm = request_frames(MASTER, OUTSTATION, &mut Sequence::new(1), &[0xC0, 0x00]);
    let in_time = at(Duration::from_millis(4_999));
    buffer(&mut session, in_time, &confirm, PhysAddr::NONE);
    let late = at(Duration::from_millis(5_001));
    handle_input(&mut session, late);

    // the event was confirmed: the next READ has none, so its response asks for no confirm
    let frames = request_frames(MASTER, OUTSTATION, &mut Sequence::new(2), &read_class_1(1));
    let input = read_input(&mut session, late, &frames, PhysAddr::NONE).expect("the request");
    assert!(poll_once(pin!(input.handle(late))).is_ready());
    assert_eq!(response(&mut session, late)[0], 0xC1);
}

// catches an unsolicited confirm that returns the outstation to idle without answering the READ
// it deferred during the wait: a request read with the confirm would be processed first, as the
// frames read are before the idle timers, and take the READ's place
#[test]
fn a_read_deferred_during_an_unsolicited_wait_is_answered_before_a_request_read_with_the_confirm() {
    let _bound = WallClockBound::new();
    let start = at(Duration::ZERO);
    let mut core = unsolicited_core(STREAM);
    let mut session = core.begin_session(None);
    // the null unsolicited response, whose confirm the outstation awaits
    assert_eq!(response(&mut session, start), [0xF0, 0x82, 0x80, 0x00]);
    // a READ of class 1 with sequence 2, which the outstation defers
    run_request(&mut session, start, PhysAddr::NONE, &read_class_1(2));
    // the confirm, and a DELAY_MEASURE with sequence 3 read with it
    let frames = [
        request_frames(MASTER, OUTSTATION, &mut Sequence::default(), &[0xD0, 0x00]),
        request_frames(MASTER, OUTSTATION, &mut Sequence::default(), &[0xC3, 0x17]),
    ]
    .concat();
    buffer(&mut session, start, &frames, PhysAddr::NONE);
    handle_input(&mut session, start);

    assert_eq!(response(&mut session, start)[..2], [0xC2, 0x81]);
    handle_input(&mut session, start);
    assert_eq!(response(&mut session, start)[..2], [0xC3, 0x81]);
}

/// The UDP address of a peer on the local network, whose host part is `host`
fn udp_peer(host: u8) -> SocketAddr {
    SocketAddr::from(([192, 168, 0, host], 20000))
}

// catches a reply that goes to where the core sends unsolicited responses, as the retry after it
// does, rather than to the peer whose frame it answers, whether offered where the core would wait
// or again after its token was dropped; and a retry that goes to that peer
#[test]
fn a_reply_to_one_udp_peer_goes_there_ahead_of_a_retry_to_the_configured_remote() {
    let _bound = WallClockBound::new();
    let remote = PhysAddr::from(udp_peer(1));
    let other = PhysAddr::from(udp_peer(2));
    let start = at(Duration::ZERO);
    let transport = OutstationTransport::bound_udp(LinkReadMode::Stream, udp_peer(1));
    let mut core = unsolicited_core(transport);
    let (mut session, _) = awaiting_unsolicited_confirm(&mut core, remote, start);

    // another peer requests link status, and the reply isn't written before the retry is due
    buffer(
        &mut session,
        start,
        &from_master(REQUEST_LINK_STATUS),
        other,
    );
    let status = reply(LINK_STATUS);
    assert_eq!(
        owed_reply(&mut session, start, false),
        (status.clone(), other)
    );
    let late = at(Duration::from_secs(5));
    assert_eq!(owed_reply(&mut session, late, true), (status, other));
    handle_input(&mut session, late);

    // the retry, with the event
    let frames = transmission(&mut session, late);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].1, remote);
    assert_eq!(
        test_data::user_data(&frames[0].0).unwrap().1[..2],
        [0xF1, 0x82]
    );
}

/// A session of `core`, built by [`new_core`] with the base configuration, that owes the ACK to
/// confirmed user data carrying a request, which it holds until the ACK is written, and holds part
/// of the frame that follows
fn owing_an_ack(core: &mut Outstation<NullApplication, Database>) -> TestSession<'_> {
    let now = at(Duration::ZERO);
    let mut session = core.begin_session(None);
    let partial = from_master(REQUEST_LINK_STATUS);
    let frames = [
        &from_master(RESET_LINK_STATES)[..],
        &confirmed(true, &REQUEST),
        &partial[..5],
    ]
    .concat();
    buffer(&mut session, now, &frames, PhysAddr::NONE);
    let ack = (reply(0x00), PhysAddr::NONE);
    // the ACK to the reset, written, then the ACK to the request, which isn't
    assert_eq!(owed_reply(&mut session, now, true), ack);
    assert_eq!(owed_reply(&mut session, now, false), ack);
    session
}

/// The session asks for new bytes, and the frame they hold is the first it answers
fn reads_only_new_frames(session: &mut TestSession<'_>) {
    let now = at(Duration::ZERO);
    buffer(
        session,
        now,
        &from_master(REQUEST_LINK_STATUS),
        PhysAddr::NONE,
    );
    assert_eq!(owed_reply(session, now, false).0, reply(LINK_STATUS));
}

// catches a session end that keeps what the connection received: the ACK, which the next
// connection would get first, the request it held up, which the next connection would handle, or
// the part of a frame, which the next connection's first frame would follow; as a dropped session
// that doesn't end, or an end that doesn't reset the stack, would keep them
#[test]
fn a_dropped_session_forgets_an_owed_ack_the_request_it_holds_and_part_of_a_frame() {
    let _bound = WallClockBound::new();
    let mut core = new_core(&base_config(), STREAM);
    drop(owing_an_ack(&mut core));
    let mut session = core.begin_session(Some(MASTER));
    reads_only_new_frames(&mut session);
}

/// A session of `core` in the unsolicited confirm wait (deadline 5 s), which processed a broadcast
/// to the mandatory-confirm address at the start, so the answer to DELAY_MEASURE 3 at `asked`
/// asks for a confirm, expected until 5 s after it
fn solicited_confirm_expected_in_the_unsolicited_wait(
    core: &mut Outstation<NullApplication, Database>,
    asked: Now,
) -> TestSession<'_> {
    let start = at(Duration::ZERO);
    let (mut session, _) = awaiting_unsolicited_confirm(core, PhysAddr::NONE, start);
    // RECORD_CURRENT_TIME to the mandatory-confirm broadcast address
    let frames = request_frames(
        MASTER,
        EndpointAddress::raw(0xFFFE),
        &mut Sequence::default(),
        &[0xC2, 0x18],
    );
    let input = read_input(&mut session, start, &frames, PhysAddr::NONE).expect("broadcast");
    assert!(poll_once(pin!(input.handle(start))).is_ready());
    run_request(&mut session, asked, PhysAddr::NONE, &[0xC3, 0x17]);
    // CON, and IIN1.0 for the broadcast
    assert_eq!(response(&mut session, asked)[..4], [0xE3, 0x81, 0x81, 0x00]);
    session
}

fn broadcast_core() -> Outstation<NullApplication, Database> {
    let mut config = base_config();
    config.support_unsolicited = true;
    config.session.process_broadcast = true;
    new_core(&config, STREAM)
}

/// The solicited confirm of DELAY_MEASURE 3
fn solicited_confirm() -> Vec<u8> {
    request_frames(MASTER, OUTSTATION, &mut Sequence::default(), &[0xC3, 0x00])
}

// catches a solicited confirm in the unsolicited confirm wait judged by when it's handled: one read
// before its timeout but handled after it would be ignored, and the next response would ask for a
// confirm of the broadcast again
#[test]
fn a_solicited_confirm_read_in_the_unsolicited_wait_before_its_timeout_is_accepted_after_it() {
    let _bound = WallClockBound::new();
    let mut core = broadcast_core();
    let start = at(Duration::ZERO);
    let mut session = solicited_confirm_expected_in_the_unsolicited_wait(&mut core, start);

    buffer(
        &mut session,
        at(Duration::from_millis(4_999)),
        &solicited_confirm(),
        PhysAddr::NONE,
    );
    let late = at(Duration::from_millis(5_001));
    handle_input(&mut session, late);
    // the unsolicited response's retry, after its own timeout
    assert_eq!(transmission(&mut session, late).len(), 1);

    // confirmed: the next response no longer reports the broadcast or asks for a confirm
    run_request(&mut session, late, PhysAddr::NONE, &[0xC4, 0x17]);
    assert_eq!(response(&mut session, late)[..4], [0xC4, 0x81, 0x80, 0x00]);
}

// catches a solicited confirm's timeout that the core doesn't wake for, or runs only with the
// unsolicited response's: across a retry, the expected confirm ends at its own deadline, which the
// core reports, and one read after that timeout has run is ignored though the unsolicited wait goes
// on. Only the deadline asserts catch a missing wake-up: the harness runs timers before it reads.
#[test]
fn a_solicited_confirm_in_the_unsolicited_wait_times_out_at_its_own_deadline() {
    let _bound = WallClockBound::new();
    let mut core = broadcast_core();
    let asked = at(Duration::from_secs(4));
    let mut session = solicited_confirm_expected_in_the_unsolicited_wait(&mut core, asked);
    let Action::Wait { deadline, .. } = session.poll(asked) else {
        panic!("expected the confirm wait");
    };
    assert_eq!(deadline, CONFIRM_DEADLINE);
    // the unsolicited retry at 5 s, whose confirm times out at 10 s
    let retry = at(Duration::from_secs(5));
    assert_eq!(transmission(&mut session, retry).len(), 1);
    let Action::Wait { deadline, .. } = session.poll(retry) else {
        panic!("expected the confirm wait");
    };
    assert_eq!(
        deadline,
        Some(MonotonicTime::from_elapsed(Duration::from_secs(9)))
    );

    let timed_out = at(Duration::from_secs(9));
    buffer(
        &mut session,
        timed_out,
        &solicited_confirm(),
        PhysAddr::NONE,
    );
    handle_input(&mut session, timed_out);
    // ignored: the next response still reports the broadcast and asks for a confirm
    run_request(&mut session, timed_out, PhysAddr::NONE, &[0xC4, 0x17]);
    assert_eq!(
        response(&mut session, timed_out)[..4],
        [0xE4, 0x81, 0x81, 0x00]
    );
}
