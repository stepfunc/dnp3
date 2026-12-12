// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Channels of several outstations. Every other file here runs a channel of one, which keeps each
//! outstation's behavior; these tests pin what a channel adds: which outstation a frame reaches,
//! the order their output goes in, broadcasts, the self address, the channel's keep-alive and the
//! end of a session.

use core::net::SocketAddr;
use core::pin::pin;
use core::time::Duration;

use crate::app::attr::{AttrProp, AttrSet, StringAttr};
use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::app::{FunctionCode, Timeout};
use crate::driver::token::{commit, Action};
use crate::driver::PhysAddr;
use crate::link::header::{AnyAddress, BroadcastConfirmMode, ControlField, Header};
use crate::link::{test_data, EndpointAddress, LinkErrorMode, LinkReadMode};
use crate::outstation::config::{ChannelConfig, OutstationConfig, OutstationTransport};
use crate::outstation::database::{
    Add, BinaryInputConfig, Database, EventClass, Update, UpdateOptions,
};
use crate::outstation::session::core_harness::{read_input, request_frames};
use crate::outstation::tests::harness::*;
use crate::outstation::traits::BroadcastAction;
use crate::outstation::{OutstationErrorKind, OutstationSetup};
use crate::transport::sequence::Sequence;
use crate::util::clock::{MonotonicTime, Now};
use crate::util::test_support::{poll_once, NullApplication, Sent};

const MASTER: u16 = 1;
/// another master, which outstations that accept only `MASTER` ignore
const OTHER_MASTER: u16 = 7;
const A: u16 = 10;
const B: u16 = 20;
const C: u16 = 30;

const STREAM: OutstationTransport = OutstationTransport::stream(LinkErrorMode::Close);

fn address(address: u16) -> EndpointAddress {
    EndpointAddress::raw(address)
}

/// An outstation at `station` that accepts requests from `MASTER` and processes broadcasts
fn config(station: u16) -> OutstationConfig {
    OutstationConfig::new(address(station))
        .master_address(address(MASTER))
        .process_broadcast(true)
}

/// A channel with no keep-alive of `stations`, added in that order, each with the default
/// database
fn channel(stations: &[OutstationConfig]) -> TestOutstation {
    channel_with(ChannelConfig::default().keep_alive(None), stations)
}

fn channel_with(channel: ChannelConfig, stations: &[OutstationConfig]) -> TestOutstation {
    let stations: Vec<_> = stations.iter().map(|x| (*x, default_database())).collect();
    TestOutstation::with_outstations(channel, STREAM, &stations)
}

/// Add binary input `index` with a class 1 event
fn add_event_at(db: &mut Database, index: u16) {
    db.add(
        index,
        Some(EventClass::Class1),
        BinaryInputConfig::default(),
    );
    db.update(
        index,
        &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
        UpdateOptions::default(),
    );
}

/// `elapsed` since the channel was built
fn at(elapsed: Duration) -> MonotonicTime {
    MonotonicTime::from_elapsed(elapsed)
}

fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

/// Expect the next thing the channel sent to be a link status request from `source` to the master
fn expect_link_status_request_from(harness: &mut CoreHarness, source: u16) {
    let sent = harness.pop_transmitted().expect("a link status request");
    assert_eq!(
        (sent.source, sent.destination, sent.sent),
        (address(source), address(MASTER), Sent::LinkStatusRequest)
    );
}

// catches routing by source or to the first outstation, the wrong outstation's database, a
// master override applied to the first outstation only, one phase for the whole channel, or a
// confirm matched to the wrong outstation
#[test]
fn a_request_to_one_outstation_is_answered_by_it_while_another_awaits_a_confirm() {
    let a = config(A).support_unsolicited(true);
    // B accepts requests only from another master, unless the session overrides it
    let b = OutstationConfig::new(address(B)).master_address(address(OTHER_MASTER));
    let mut outstation = channel(&[a, b]);
    let mut harness = outstation.begin_with_master(MASTER);

    // A confirms its startup, enables unsolicited responses, and reports an event
    harness.expect_response_from(A, &null_unsolicited(0));
    harness.check_events_of(A, &[Event::EnterUnsolicitedConfirmWait(0)]);
    harness.send_to(A, &unsolicited_confirm(0));
    harness.check_events_of(A, &[Event::UnsolicitedConfirmReceived(0)]);
    harness.send_to(A, ENABLE_UNSOLICITED_SEQ_0);
    harness.expect_response_from(A, &empty_response(0, 0));
    harness.transaction_on(A, add_binary_event);
    harness.expect_response_from(A, &unsolicited(1, iin1::RESTART, &g2v1_events(0..1)));
    harness.check_events_of(A, &[Event::EnterUnsolicitedConfirmWait(1)]);

    // only B's database has an event at index 3
    harness.transaction_on(B, |db| add_event_at(db, 3));
    harness.send_to(B, &read_class_1(0));
    harness.expect_response_from(B, &g2v1_response(0, iin1::RESTART, 0, 3..4));
    harness.check_events_of(B, &[Event::EnterSolicitedConfirmWait(0)]);

    // A's confirm clears A's event and leaves B waiting for its own
    harness.send_to(A, &unsolicited_confirm(1));
    harness.check_events_of(
        A,
        &[
            Event::UnsolicitedConfirmReceived(1),
            Event::BeginConfirm,
            Event::Cleared(0),
            Event::EndConfirm(empty_buffer_state()),
        ],
    );
    harness.send_to(B, &confirm(0));
    harness.check_events_of(
        B,
        &[
            Event::SolicitedConfirmReceived(0),
            Event::BeginConfirm,
            Event::Cleared(0),
            Event::EndConfirm(empty_buffer_state()),
        ],
    );
}

// catches two outstations silently sharing an address, the one a setup starts with included
#[test]
fn a_channel_has_one_outstation_per_address() {
    let database = || Database::new(default_database());
    let mut setup = OutstationSetup::single(config(A), database(), NullApplication);
    setup
        .add_outstation(config(B), database(), NullApplication)
        .unwrap();
    let err = setup
        .add_outstation(config(A), database(), NullApplication)
        .unwrap_err();
    assert_eq!(err.kind(), OutstationErrorKind::DuplicateAddress);
}

// catches input handed over while another outstation's transmission is staged, which would take
// B's request in the middle of A's response
#[test]
fn a_response_goes_out_whole_before_the_next_request_is_taken() {
    let mut outstation = channel(&[config(A), config(B)]);
    let mut harness = outstation.begin();
    // A's static values take two frames
    harness.transaction_on(A, |db| add_binaries(db, 300, 0));
    let mut seq = Sequence::default();
    let requests = [
        request_frames(address(MASTER), address(A), &mut seq, &read_class_0(0)),
        request_frames(
            address(MASTER),
            address(B),
            &mut seq,
            &app_request(FunctionCode::ColdRestart, 0, &[]),
        ),
    ]
    .concat();

    let now = harness.now();
    let input = read_input(harness.session(), now, &requests, PhysAddr::NONE).unwrap();
    assert!(poll_once(pin!(input.handle(now))).is_ready());
    let mut frames = 0;
    loop {
        let Action::Transmit { tx, .. } = harness.session().poll(now) else {
            panic!("expected the next frame of A's response");
        };
        assert_eq!(tx.chunk().bytes()[6..8], A.to_le_bytes());
        frames += 1;
        let more = commit(tx, now).is_some();
        // B's request is still unread
        assert_eq!(harness.drain_events_of(B), []);
        if !more {
            break;
        }
    }
    assert_eq!(frames, 2);

    // then B's request
    let Action::Input { input, .. } = harness.session().poll(now) else {
        panic!("expected B's request");
    };
    assert!(poll_once(pin!(input.handle(now))).is_ready());
    assert_eq!(harness.drain_events_of(B), [Event::ColdRestart(None)]);
    let Action::Transmit { tx, .. } = harness.session().poll(now) else {
        panic!("expected B's response");
    };
    assert_eq!(tx.chunk().bytes()[6..8], B.to_le_bytes());
    assert!(commit(tx, now).is_none());
}

// catches a broadcast that reaches only the first outstation, stops at one that ignores it, or
// bypasses an outstation's phase, so a waiting outstation keeps retrying, or that gets a response;
// and timers run in the order of the addresses instead of the order added
#[test]
fn a_broadcast_reaches_every_outstation_in_turn() {
    let a = config(A).support_unsolicited(true);
    let b = config(B).support_unsolicited(true);
    // added first, and ignores broadcasts
    let c = OutstationConfig::new(address(C)).master_address(address(MASTER));
    let mut outstation = channel(&[c, b, a]);
    let mut harness = outstation.begin();

    // B, added before A, starts first
    for station in [B, A] {
        harness.expect_response_from(station, &null_unsolicited(0));
        harness.check_events_of(station, &[Event::EnterUnsolicitedConfirmWait(0)]);
    }
    for station in [A, B] {
        harness.send_to(station, &unsolicited_confirm(0));
        harness.check_events_of(station, &[Event::UnsolicitedConfirmReceived(0)]);
        harness.send_to(station, ENABLE_UNSOLICITED_SEQ_0);
        harness.expect_response_from(station, &empty_response(0, 0));
    }
    // B reports an event and waits for its confirm, with retries left
    harness.transaction_on(B, add_binary_event);
    harness.expect_response_from(B, &unsolicited(1, iin1::RESTART, &g2v1_events(0..1)));
    harness.check_events_of(B, &[Event::EnterUnsolicitedConfirmWait(1)]);

    harness.send_broadcast(
        BroadcastConfirmMode::NotRequired,
        &disable_unsolicited(1, [true, true, true]),
    );
    let received = |action| {
        [Event::BroadcastReceived(
            FunctionCode::DisableUnsolicited,
            action,
        )]
    };
    harness.check_events_of(C, &received(BroadcastAction::IgnoredByConfiguration));
    harness.check_events_of(A, &received(BroadcastAction::Processed));
    harness.check_events_of(B, &received(BroadcastAction::Processed));

    // B's wait times out without a retry, and B then reports the broadcast
    harness.advance(secs(5));
    harness.check_events_of(B, &[Event::UnsolicitedConfirmTimeout(1, false)]);
    harness.expect_nothing_sent();
    harness.send_to(B, &record_current_time(1));
    let iin = iin1::RESTART | iin1::CLASS_1 | iin1::BROADCAST;
    harness.expect_response_from(B, &solicited(1, false, iin, 0));
}

// catches one outstation's master filter or parse options used for every outstation a broadcast
// reaches
#[test]
fn each_outstation_judges_a_broadcast_by_its_own_settings() {
    let a = config(A);
    let b = config(B)
        .respond_to_any_master(true)
        .parse_zero_length_strings(true);
    let mut outstation = channel(&[a, b]);
    let mut harness = outstation.begin();

    // from a master only B accepts
    harness.send_from(OTHER_MASTER, 0xFFFF, &record_current_time(0));
    harness.check_events_of(
        B,
        &[Event::BroadcastReceived(
            FunctionCode::RecordCurrentTime,
            BroadcastAction::Processed,
        )],
    );
    harness.check_events_of(A, &[]);

    // WRITE g110v0, an octet string of zero length, which only B parses
    harness.send_broadcast(
        BroadcastConfirmMode::NotRequired,
        &[0xC1, 0x02, 110, 0, 0x00, 0, 0],
    );
    let received = |action| [Event::BroadcastReceived(FunctionCode::Write, action)];
    harness.check_events_of(A, &received(BroadcastAction::BadObjectHeaders));
    harness.check_events_of(B, &received(BroadcastAction::Processed));
}

// catches the self address given to the lowest address instead of the first added, segments
// assembled by the address on the wire instead of the station it resolves to, or an answer from
// the self address
#[test]
fn the_first_outstation_added_that_answers_the_self_address_does() {
    let mut outstation = channel(&[
        config(B).respond_to_self_address(true),
        config(A).respond_to_self_address(true),
    ]);
    let mut harness = outstation.begin();
    let segment = |destination: u16, fir, fin, seq, data: &[u8]| {
        let header = Header::new(
            ControlField::from(0xC4),
            AnyAddress::from(destination),
            address(MASTER).wrap(),
        );
        test_data::data_frame(header, test_data::segment(fir, fin, seq), data)
    };
    let [first, rest] = record_current_time(0);
    harness.send_raw(
        &[
            segment(0xFFFC, true, false, 0, &[first]),
            segment(B, false, true, 1, &[rest]),
        ]
        .concat(),
    );
    harness.expect_response_from(B, &empty_response(0, 0));
}

const KEEP_ALIVE: Duration = Duration::from_secs(10);

/// A channel of B, then A, which sends a keep-alive after `KEEP_ALIVE`
fn keep_alive_channel(b: OutstationConfig) -> TestOutstation {
    let channel =
        ChannelConfig::default().keep_alive(Some(crate::app::Period::saturating(KEEP_ALIVE)));
    channel_with(channel, &[b, config(A)])
}

// catches a keep-alive per outstation or serviced by the lowest address, one that any fragment
// restarts, or one restarted when its request is offered instead of when it's written
#[test]
fn the_first_outstation_added_sends_the_channels_keep_alive() {
    let mut outstation = keep_alive_channel(config(B));
    let mut harness = outstation.begin();

    harness.advance(KEEP_ALIVE);
    expect_link_status_request_from(&mut harness, B);

    // a request to A restarts it, and a request from another master doesn't
    harness.advance(secs(4));
    harness.send_to(A, &record_current_time(0));
    harness.expect_response_from(A, &empty_response(0, 0));
    harness.advance(secs(4));
    harness.send_from(OTHER_MASTER, A, &record_current_time(1));
    harness.expect_nothing_sent();
    harness.advance(secs(6) - Duration::from_millis(1));
    harness.expect_nothing_sent();
    harness.advance(Duration::from_millis(1));
    assert_eq!(harness.elapsed(), secs(24));
    expect_link_status_request_from(&mut harness, B);

    // the next is due a period after the request is written, not after it's offered
    harness.set_time(at(secs(34)));
    let now = harness.now();
    let Action::Transmit { tx, .. } = harness.session().poll(now) else {
        panic!("expected a link status request");
    };
    assert_eq!(tx.chunk().bytes()[6..8], B.to_le_bytes());
    // written 3 seconds after it was offered
    let written = Now::new(at(secs(37)), None);
    assert!(commit(tx, written).is_none());
    harness.set_time(at(secs(37)));
    let Action::Wait { deadline, .. } = harness.session().poll(written) else {
        panic!("expected a wait");
    };
    assert_eq!(deadline, Some(at(secs(47))));
}

// catches a keep-alive deadline that the other outstation reports though only the first can send
// it, which leaves the core polling at a deadline nobody services
#[test]
fn a_keep_alive_due_during_a_confirm_wait_goes_out_after_the_wait() {
    let b = config(B)
        .support_unsolicited(true)
        .max_unsolicited_retries(Some(0))
        .confirm_timeout(Timeout::from_secs(6).unwrap());
    let mut outstation = keep_alive_channel(b);
    let mut harness = outstation.begin();
    harness.expect_response_from(B, &null_unsolicited(0));
    harness.check_events_of(B, &[Event::EnterUnsolicitedConfirmWait(0)]);

    // the second wait runs from 6 to 12 seconds, so the keep-alive falls due inside it, at 10
    harness.advance(secs(6));
    harness.check_events_of(B, &[Event::UnsolicitedConfirmTimeout(0, false)]);
    harness.expect_response_from(B, &null_unsolicited(1));
    harness.check_events_of(B, &[Event::EnterUnsolicitedConfirmWait(1)]);
    harness.advance(secs(4));
    harness.expect_nothing_sent();
    assert_eq!(harness.deadline(), Some(at(secs(12))));
    harness.advance(secs(2) - Duration::from_millis(1));
    harness.expect_nothing_sent();
    harness.advance(Duration::from_millis(1));
    harness.check_events_of(B, &[Event::UnsolicitedConfirmTimeout(1, false)]);
    expect_link_status_request_from(&mut harness, B);
    harness.expect_response_from(B, &null_unsolicited(2));
    harness.check_events_of(B, &[Event::EnterUnsolicitedConfirmWait(2)]);
}

// catches an end that re-arms only the first outstation's database, or that restarts the
// keep-alive
#[test]
fn the_end_of_a_session_re_arms_every_database_and_keeps_the_keep_alive() {
    let mut outstation = keep_alive_channel(config(B));
    {
        let mut harness = outstation.begin();
        for station in [A, B] {
            harness.transaction_on(station, add_binary_event);
        }
        harness.advance(secs(1));
        for station in [A, B] {
            harness.send_to(station, &read_class_1(0));
            harness.expect_response_from(station, &g2v1_response(0, iin1::RESTART, 0, 0..1));
            harness.check_events_of(station, &[Event::EnterSolicitedConfirmWait(0)]);
        }
        harness.advance(secs(3));
    }

    let mut harness = outstation.begin();
    // a request at 1 second restarted it
    assert_eq!(harness.deadline(), Some(at(secs(11))));
    // the events sent but not confirmed are unwritten again before a READ selects them
    for station in [A, B] {
        harness.send_to(station, &record_current_time(0));
        harness.expect_response_from(
            station,
            &solicited(0, false, iin1::RESTART | iin1::CLASS_1, 0),
        );
        harness.send_to(station, &read_class_1(1));
        harness.expect_response_from(station, &g2v1_response(1, iin1::RESTART, 0, 0..1));
        harness.check_events_of(station, &[Event::EnterSolicitedConfirmWait(1)]);
    }
}

/// Define a writable user-assigned location in the database of each of `stations`, and have their
/// applications answer a WRITE of it later if `defer`
fn writable_location(harness: &mut CoreHarness, stations: &[(u16, bool)]) {
    for &(station, defer) in stations {
        harness.transaction_on(station, |db| {
            db.define_attr(
                AttrProp::writable(),
                StringAttr::UserAssignedLocation.with_value("old"),
            )
            .unwrap();
        });
        harness
            .application_data_of(station)
            .lock()
            .unwrap()
            .defer_attr_writes = defer;
    }
}

/// WRITE "new" to the user-assigned location
fn write_location(seq: u8) -> Vec<u8> {
    let mut bytes = vec![0xC0 | seq, 0x02, 0x00, 245, 0x00, 0, 0, 1, 3];
    bytes.extend_from_slice(b"new");
    bytes
}

const LOCATION_WRITTEN: Event = Event::WriteDeviceAttr(AttrSet::Default, 245);

// catches a recovery that resets every outstation
#[test]
fn a_dropped_input_recovers_only_the_outstation_whose_callback_was_cut_off() {
    let mut outstation = channel(&[config(A), config(B)]);
    let mut harness = outstation.begin();
    writable_location(&mut harness, &[(B, true)]);
    harness.transaction_on(A, add_binary_event);
    harness.send_to(A, &read_class_1(0));
    harness.expect_response_from(A, &g2v1_response(0, iin1::RESTART, 0, 0..1));
    harness.check_events_of(A, &[Event::EnterSolicitedConfirmWait(0)]);

    let now = harness.now();
    let request = request_frames(
        address(MASTER),
        address(B),
        &mut Sequence::default(),
        &write_location(1),
    );
    let input = read_input(harness.session(), now, &request, PhysAddr::NONE).unwrap();
    assert!(poll_once(pin!(input.handle(now))).is_pending());
    harness.check_events_of(B, &[LOCATION_WRITTEN]);

    // A's confirm wait goes on, and B answers the next request
    harness.send_to(A, &confirm(0));
    harness.check_events_of(
        A,
        &[
            Event::SolicitedConfirmReceived(0),
            Event::BeginConfirm,
            Event::Cleared(0),
            Event::EndConfirm(empty_buffer_state()),
        ],
    );
    harness.send_to(B, &record_current_time(2));
    harness.expect_response_from(B, &empty_response(2, 0));
}

// catches a broadcast replayed from the start, carried on to the outstations after the one whose
// callback was cut off, or sent to the outstations in the order of their addresses instead of the
// order added
#[test]
fn a_dropped_broadcast_goes_no_further() {
    let mut outstation = channel(&[config(C), config(B), config(A)]);
    let mut harness = outstation.begin();
    writable_location(&mut harness, &[(C, false), (B, true), (A, false)]);

    let now = harness.now();
    let request = request_frames(
        address(MASTER),
        EndpointAddress::raw(BroadcastConfirmMode::NotRequired.address()),
        &mut Sequence::default(),
        &write_location(0),
    );
    let input = read_input(harness.session(), now, &request, PhysAddr::NONE).unwrap();
    assert!(poll_once(pin!(input.handle(now))).is_pending());
    let processed = Event::BroadcastReceived(FunctionCode::Write, BroadcastAction::Processed);
    harness.check_events_of(C, &[LOCATION_WRITTEN, processed]);
    harness.check_events_of(B, &[LOCATION_WRITTEN]);

    // the harness checks that no outstation reported anything more
    harness.poll_until_idle();
}

// catches a busy loop or a panic in a channel with no outstations
#[test]
fn a_channel_of_no_outstations_answers_nothing_and_waits() {
    let mut outstation = TestOutstation::with_outstations(ChannelConfig::default(), STREAM, &[]);
    let mut harness = outstation.begin();
    assert_eq!(harness.deadline(), None);
    harness.send_from(MASTER, A, &read_class_0(0));
    harness.send_broadcast(BroadcastConfirmMode::NotRequired, &record_current_time(1));
    harness.expect_nothing_sent();
    harness.expect_no_reply();
    assert_eq!(harness.deadline(), None);
}

// catches the wait taken from the first outstation with a deadline instead of the earliest
#[test]
fn the_channel_waits_until_the_earliest_deadline_of_its_outstations() {
    let a = config(A).confirm_timeout(Timeout::from_secs(10).unwrap());
    let b = config(B).confirm_timeout(Timeout::from_secs(2).unwrap());
    let mut outstation = channel(&[a, b]);
    let mut harness = outstation.begin();
    for station in [A, B] {
        harness.transaction_on(station, add_binary_event);
        harness.send_to(station, &read_class_1(0));
        harness.expect_response_from(station, &g2v1_response(0, iin1::RESTART, 0, 0..1));
        harness.check_events_of(station, &[Event::EnterSolicitedConfirmWait(0)]);
    }

    assert_eq!(harness.deadline(), Some(at(secs(2))));
    harness.advance(secs(2));
    harness.check_events_of(B, &[Event::SolicitedConfirmTimeout(0)]);
    harness.check_events_of(A, &[]);
    harness.send_to(A, &confirm(0));
    harness.check_events_of(
        A,
        &[
            Event::SolicitedConfirmReceived(0),
            Event::BeginConfirm,
            Event::Cleared(0),
            Event::EndConfirm(empty_buffer_state()),
        ],
    );
}

// catches the channel's transport given to the first outstation only, so another's unsolicited
// response goes nowhere
#[test]
fn every_outstation_sends_what_it_starts_to_the_remote_of_a_bound_udp_socket() {
    let remote: SocketAddr = "127.0.0.1:20001".parse().unwrap();
    let transport = OutstationTransport::bound_udp(LinkReadMode::Datagram, remote);
    let stations = [
        (config(A), default_database()),
        (config(B).support_unsolicited(true), default_database()),
    ];
    let channel = ChannelConfig::default().keep_alive(None);
    let mut outstation = TestOutstation::with_outstations(channel, transport, &stations);
    let mut harness = outstation.begin();
    let sent = harness
        .pop_transmitted()
        .expect("B's null unsolicited response");
    assert_eq!(
        (sent.source, sent.destination, sent.phys, sent.sent),
        (
            address(B),
            address(MASTER),
            PhysAddr::from(remote),
            Sent::Fragment(null_unsolicited(0).to_vec())
        )
    );
    harness.check_events_of(B, &[Event::EnterUnsolicitedConfirmWait(0)]);
}
