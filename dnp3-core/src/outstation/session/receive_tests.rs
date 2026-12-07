// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Tests of the outstation's receive side on the core: how a link-layer reply goes on the wire
//! ahead of what the core transmits, and what the core forgets when a connection ends or a session
//! starts.

use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::driver::token::commit;
use crate::driver::PhysAddr;
use crate::link::LinkErrorMode;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::database::PreparedDatabase;
use crate::outstation::database::Update;
use crate::outstation::database::UpdateOptions;
use crate::outstation::session::core_harness::read_input;
use crate::outstation::session::core_harness::request_frames;
use crate::outstation::OutstationTransport;
use crate::transport::header as transport;
use crate::transport::sequence::Sequence;
use crate::util::test_support::feed_raw;
use crate::util::test_support::poll_once;
use crate::util::test_support::NullApplication;
use crate::util::test_support::WallClockBound;
use std::net::SocketAddr;
use std::pin::pin;
use std::time::Duration;

use crate::app::Timeout;
use crate::driver::token::{Output, ReceiveStep};
use crate::link::header::{ControlField, Header};
use crate::link::{test_data, EndpointAddress, LinkReadMode};
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::{
    Add, BinaryInputConfig, Database, DatabaseConfig, EventBufferConfig, EventClass,
};
use crate::outstation::session::core::Outstation;
use crate::transport::writer::Transmission;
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

fn base_config() -> OutstationConfig {
    let mut config = OutstationConfig::new(OUTSTATION, MASTER);
    config.unsolicited = false;
    config.keep_alive = None;
    config.confirm_timeout = Timeout::from_secs(5).unwrap();
    config
}

/// A stream that closes on a malformed frame
const STREAM: OutstationTransport = OutstationTransport::stream(LinkErrorMode::Close);

fn new_core(
    config: &OutstationConfig,
    transport: OutstationTransport,
) -> Outstation<NullApplication, Database> {
    let mut db = Database::new(DatabaseConfig::new(EventBufferConfig::all_types(10)));
    db.with_database(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    });
    let mut core = Outstation::new(
        config,
        transport,
        PreparedDatabase::new(db),
        NullApplication,
        at(Duration::ZERO).monotonic,
    );
    core.begin_session(None);
    core
}

/// The transport header and data of every frame of the transmission the core offers at `now`,
/// written at `now`, with the destination of each
fn transmission(
    core: &mut Outstation<NullApplication, Database>,
    now: Now,
) -> Vec<(Vec<u8>, PhysAddr)> {
    let mut frames = Vec::new();
    let Output::Transmit { mut tx, .. } = core.poll(now) else {
        panic!("expected a transmission");
    };
    loop {
        let chunk = tx.chunk();
        frames.push((chunk.bytes.to_vec(), chunk.destination));
        let Some(core) = commit(tx, now) else {
            return frames;
        };
        let Output::Transmit { tx: next, .. } = core.poll(now) else {
            return frames;
        };
        tx = next;
    }
}

/// The fragment the core transmits next at `now`, in a single frame
fn response(core: &mut Outstation<NullApplication, Database>, now: Now) -> Vec<u8> {
    let frames = transmission(core, now);
    assert_eq!(frames.len(), 1);
    let (header, data) = test_data::user_data(&frames[0].0).expect("a response");
    assert!(header.fir && header.fin);
    data
}

/// Feed `bytes` from `source` to the core's receive side while it holds nothing, without stepping
/// past the read
fn buffer(
    core: &mut Outstation<NullApplication, Database>,
    now: Now,
    bytes: &[u8],
    source: PhysAddr,
) {
    let Output::Wait { receive, .. } = core.poll(now) else {
        panic!("expected the receive side");
    };
    let ReceiveStep::Read { mut read, .. } = receive.step() else {
        panic!("expected a read");
    };
    let count = read
        .space()
        .iter_mut()
        .zip(bytes)
        .map(|(dest, src)| *dest = *src)
        .count();
    assert_eq!(count, bytes.len());
    drop(read.received(count, source));
}

/// Feed `request` from the master at `source` to the core's receive side at `now`, and handle it
fn run_request(
    core: &mut Outstation<NullApplication, Database>,
    now: Now,
    source: PhysAddr,
    request: &[u8],
) {
    let frames = request_frames(MASTER, OUTSTATION, &mut Sequence::default(), request);
    let input = read_input(core, now, &frames, source).expect("the request");
    assert!(poll_once(pin!(input.handle(now))).is_ready());
}

/// A core configured for unsolicited responses, receiving as `receive` says, whose remote is
/// `remote`, which had its null unsolicited response confirmed and unsolicited responses enabled by
/// the master at `remote`, and then sent binary input 0's event in an unsolicited response at
/// `now`, whose transport header and data it returns, and which waits for its confirm
fn awaiting_unsolicited_confirm(
    transport: OutstationTransport,
    remote: PhysAddr,
    now: Now,
) -> (
    Outstation<NullApplication, Database>,
    (transport::Header, Vec<u8>),
) {
    let mut config = base_config();
    config.unsolicited = true;
    let mut core = new_core(&config, transport);
    let master = remote;
    assert_eq!(response(&mut core, now), [0xF0, 0x82, 0x80, 0x00]);
    run_request(&mut core, now, master, &[0xD0, 0x00]);
    // ENABLE_UNSOLICITED for class 1
    run_request(&mut core, now, master, &[0xC0, 0x14, 60, 2, 0x06]);
    assert_eq!(response(&mut core, now), [0xC0, 0x81, 0x80, 0x00]);
    core.with_database(|db| {
        db.update(
            0,
            &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
    });
    let frames = transmission(&mut core, now);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].1, remote);
    let unsolicited = test_data::user_data(&frames[0].0).expect("a response");
    // UNSOLICITED_RESPONSE with sequence 1, waiting for its confirm
    assert_eq!(unsolicited.1[..2], [0xF1, 0x82]);
    (core, unsolicited)
}

// catches a staged transmission formatted while a link-layer reply goes ahead of it, which takes
// its transport sequence number, and logs it, before the reply is written, though the reply still
// goes first
#[test]
fn a_transmission_waits_unformatted_behind_a_reply() {
    let _bound = WallClockBound::new();
    let start = at(Duration::ZERO);
    let (mut core, _) = awaiting_unsolicited_confirm(STREAM, PhysAddr::NONE, start);
    let (_, seq) = core.formatting();

    // a link status request, whose reply isn't written before the confirm times out
    buffer(
        &mut core,
        start,
        &from_master(REQUEST_LINK_STATUS),
        PhysAddr::NONE,
    );
    {
        let Output::Wait { receive, .. } = core.poll(start) else {
            panic!("expected the receive side");
        };
        assert!(matches!(receive.step(), ReceiveStep::Reply { .. }));
    }
    {
        let Output::Transmit { tx, .. } = core.poll(at(Duration::from_secs(5))) else {
            panic!("expected the reply");
        };
        assert_eq!(tx.chunk().bytes, reply(LINK_STATUS));
    }
    // the retry is staged, but not formatted
    assert_eq!(core.formatting(), (Some(Transmission::START), seq));
}

/// DELAY_MEASURE with sequence 1, which the core answers while it waits for an unsolicited
/// confirm
const DELAY_MEASURE: [u8; 2] = [0xC1, 0x17];

// catches a receive side that hands over the input before the replies it held up, or loses it; a
// reply that takes a transport sequence number, or a retry that doesn't take the next one; and a
// retry staged before the confirm times out, ahead of the response to a request already received
#[test]
fn a_reply_is_followed_by_its_input_and_the_retry_comes_at_the_next_poll() {
    let _bound = WallClockBound::new();
    let start = at(Duration::ZERO);
    let (mut core, unsolicited) = awaiting_unsolicited_confirm(STREAM, PhysAddr::NONE, start);

    // DELAY_MEASURE in confirmed user data, which the core ACKs, then hands over
    let frames = [
        from_master(RESET_LINK_STATES),
        confirmed(true, &DELAY_MEASURE),
    ]
    .concat();
    buffer(&mut core, start, &frames, PhysAddr::NONE);
    let now = at(Duration::from_secs(1));
    let mut replies = Vec::new();
    {
        let Output::Wait { receive, .. } = core.poll(now) else {
            panic!("expected the receive side");
        };
        let (input, _) = feed_raw(receive, &[], PhysAddr::NONE, &mut replies).unwrap();
        let input = input.expect("the request");
        assert!(poll_once(pin!(input.handle(now))).is_ready());
    }
    let ack = (reply(0x00), PhysAddr::NONE);
    assert_eq!(replies, [ack.clone(), ack]);

    // the response, before the confirm times out
    let after_unsolicited = Sequence::new(unsolicited.0.seq.next());
    let frames = transmission(&mut core, now);
    assert_eq!(frames.len(), 1);
    let (response_header, response) = test_data::user_data(&frames[0].0).expect("a response");
    assert_eq!(response[..2], [0xC1, 0x81]);
    assert_eq!(
        response_header.to_u8(),
        transport::Header::new(true, true, after_unsolicited).to_u8()
    );
    let Output::Wait { deadline, .. } = core.poll(now) else {
        panic!("expected the confirm wait");
    };
    assert_eq!(
        deadline,
        Some(MonotonicTime::from_elapsed(Duration::from_secs(5)))
    );

    // then the retry, at the poll after the confirm times out, with the next sequence number
    let frames = transmission(&mut core, at(Duration::from_secs(5)));
    assert_eq!(frames.len(), 1);
    let (header, data) = test_data::user_data(&frames[0].0).expect("a response");
    assert_eq!(data, unsolicited.1);
    assert_eq!(
        header.to_u8(),
        transport::Header::new(true, true, Sequence::new(after_unsolicited.next())).to_u8()
    );
}

/// The UDP address of a peer on the local network, whose host part is `host`
fn udp_peer(host: u8) -> SocketAddr {
    SocketAddr::from(([192, 168, 0, host], 20000))
}

// catches a reply that goes to where the core sends unsolicited responses, as the transmission it
// goes ahead of does, rather than to the peer whose frame it answers; and a retry that goes to that
// peer
#[test]
fn a_reply_to_one_udp_peer_goes_there_ahead_of_a_retry_to_the_configured_remote() {
    let _bound = WallClockBound::new();
    let remote = PhysAddr::from(udp_peer(1));
    let other = PhysAddr::from(udp_peer(2));
    let start = at(Duration::ZERO);
    let transport = OutstationTransport::bound_udp(LinkReadMode::Stream, udp_peer(1));
    let (mut core, _) = awaiting_unsolicited_confirm(transport, remote, start);

    // another peer requests link status, and the reply isn't written before the retry is due
    buffer(&mut core, start, &from_master(REQUEST_LINK_STATUS), other);
    {
        let Output::Wait { receive, .. } = core.poll(start) else {
            panic!("expected the receive side");
        };
        let ReceiveStep::Reply {
            reply: reply_token, ..
        } = receive.step()
        else {
            panic!("expected the reply");
        };
        assert_eq!(reply_token.chunk().destination, other);
    }

    let frames = transmission(&mut core, at(Duration::from_secs(5)));
    let destinations: Vec<PhysAddr> = frames.iter().map(|(_, to)| *to).collect();
    assert_eq!(destinations, [other, remote]);
    assert_eq!(frames[0].0, reply(LINK_STATUS));
    // the retry, with the event
    assert_eq!(
        test_data::user_data(&frames[1].0).unwrap().1[..2],
        [0xF1, 0x82]
    );
}

/// A core that owes the ACK to confirmed user data carrying a request, which it holds until the
/// ACK is written, and holds part of the frame that follows
fn owing_an_ack() -> Outstation<NullApplication, Database> {
    let now = at(Duration::ZERO);
    let mut core = new_core(&base_config(), STREAM);
    let partial = from_master(REQUEST_LINK_STATUS);
    let frames = [
        &from_master(RESET_LINK_STATES)[..],
        &confirmed(true, &REQUEST),
        &partial[..5],
    ]
    .concat();
    buffer(&mut core, now, &frames, PhysAddr::NONE);
    let Output::Wait { receive, .. } = core.poll(now) else {
        panic!("expected the receive side");
    };
    let ReceiveStep::Reply {
        reply: reset_ack, ..
    } = receive.step()
    else {
        panic!("expected the ACK to the reset");
    };
    assert!(matches!(
        reset_ack.written().step(),
        ReceiveStep::Reply { .. }
    ));
    core
}

/// The receive side asks for new bytes, and the frame they hold is the first it answers
fn reads_only_new_frames(core: &mut Outstation<NullApplication, Database>) {
    let now = at(Duration::ZERO);
    buffer(core, now, &from_master(REQUEST_LINK_STATUS), PhysAddr::NONE);
    let Output::Wait { receive, .. } = core.poll(now) else {
        panic!("expected the receive side");
    };
    let ReceiveStep::Reply {
        reply: reply_token, ..
    } = receive.step()
    else {
        panic!("expected the reply to the new frame");
    };
    assert_eq!(reply_token.chunk().bytes, reply(LINK_STATUS));
}

// catches a session end that keeps what the connection received: the ACK, which the next
// connection would get first, the request it held up, which the next connection would handle, or
// the part of a frame, which the next connection's first frame would follow
#[test]
fn a_session_end_forgets_an_owed_ack_the_request_it_holds_and_part_of_a_frame() {
    let _bound = WallClockBound::new();
    let mut core = owing_an_ack();
    core.end_session();
    core.begin_session(None);
    reads_only_new_frames(&mut core);
}

// catches an abandoned session that keeps what the connection received, as above, which a
// connection that replaces it would get
#[test]
fn an_abandoned_session_forgets_an_owed_ack_the_request_it_holds_and_part_of_a_frame() {
    let _bound = WallClockBound::new();
    let mut core = owing_an_ack();
    core.abandon();
    core.begin_session(None);
    reads_only_new_frames(&mut core);
}

// catches a session start that keeps what an earlier connection received, as a core that no
// teardown reset would
#[test]
fn a_session_start_forgets_an_owed_ack_the_request_it_holds_and_part_of_a_frame() {
    let _bound = WallClockBound::new();
    let mut core = owing_an_ack();
    core.begin_session(Some(MASTER));
    reads_only_new_frames(&mut core);
}

// catches a receive side that keeps what it reads between sessions: a link status request or a
// link reset would get a reply, and a malformed frame would close the connection, before any
// session began on it
#[test]
fn between_sessions_the_receive_side_reads_and_discards_without_replying_or_closing() {
    let _bound = WallClockBound::new();
    let now = at(Duration::ZERO);
    let mut core = new_core(&base_config(), STREAM);
    core.end_session();
    let mut malformed = from_master(REQUEST_LINK_STATUS);
    // the header's CRC
    malformed[9] ^= 0xFF;

    let Output::Wait { mut receive, .. } = core.poll(now) else {
        panic!("expected the receive side");
    };
    for bytes in [
        from_master(REQUEST_LINK_STATUS),
        from_master(RESET_LINK_STATES),
        malformed,
    ] {
        let ReceiveStep::Read { mut read, .. } = receive.step() else {
            panic!("expected only reads");
        };
        let count = read
            .space()
            .iter_mut()
            .zip(&bytes)
            .map(|(dest, src)| *dest = *src)
            .count();
        receive = read.received(count, PhysAddr::NONE);
    }
    assert!(matches!(receive.step(), ReceiveStep::Read { .. }));
}
