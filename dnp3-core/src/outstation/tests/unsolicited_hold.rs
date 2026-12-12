// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The unsolicited hold and count: when a series of unsolicited responses with events starts, as
//! events arrive in each phase, are read, or change class, and with a retry delay, an event too
//! big for the response, and several outstations on a channel. The other unsolicited tests run
//! without a hold, which keeps the default of sending at once

use core::num::NonZeroU16;
use core::time::Duration;

use crate::app::measurement::{BinaryInput, Flags, OctetString, Time};
use crate::app::{BufferSize, FunctionCode, Period};
use crate::link::{EndpointAddress, LinkErrorMode};
use crate::outstation::config::{
    ChannelConfig, OutstationConfig, OutstationTransport, UnsolicitedHold,
};
use crate::outstation::database::{
    Add, BinaryInputConfig, Database, DatabaseConfig, EventBufferConfig, EventClass,
    OctetStringConfig, Update, UpdateOptions,
};
use crate::outstation::tests::harness::*;
use crate::outstation::PointType;

/// the hold of most tests
const HOLD: Duration = Duration::from_secs(2);

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn hold_of(hold: Duration) -> UnsolicitedHold {
    UnsolicitedHold::new(Period::saturating(hold))
}

fn count(count: u16) -> NonZeroU16 {
    NonZeroU16::new(count).unwrap()
}

/// The harness outstation, with unsolicited responses held as `hold` says
fn holding(hold: UnsolicitedHold) -> OutstationConfig {
    get_default_unsolicited_config().unsolicited_hold(Some(hold))
}

/// An outstation with `config` and the default database, on a channel without keep-alives, which
/// would break the silences
fn outstation(config: OutstationConfig) -> TestOutstation {
    TestOutstation::new(without_keep_alive(config))
}

/// binary input `index` in `class`
fn add_binary(db: &mut Database, index: u16, class: EventClass) {
    db.add(index, Some(class), BinaryInputConfig::default());
}

/// binary input `index` changes to `value`, which makes an event
fn set_binary(db: &mut Database, index: u16, value: bool) {
    db.update(
        index,
        &BinaryInput::new(value, Flags::ONLINE, Time::synchronized(0)),
        UpdateOptions::default(),
    );
}

/// g2v1 events of binary inputs, each `(index, value)` with the ONLINE flag, in one header
fn g2v1_of(events: &[(u16, bool)]) -> Vec<u8> {
    let mut bytes = vec![0x02, 0x01, 0x28];
    bytes.extend(u16::try_from(events.len()).unwrap().to_le_bytes());
    for (index, value) in events {
        bytes.extend(index.to_le_bytes());
        bytes.push(if *value { 0x81 } else { 0x01 });
    }
    bytes
}

/// Catches sending at once, sending only the first event, a hold restarted by later events, and a
/// hold the core doesn't report as its deadline, which no wakeup but the deadline would end
#[test]
fn the_first_event_starts_the_hold_and_later_ones_go_with_it() {
    let mut outstation = outstation(holding(hold_of(HOLD)));
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| add_binaries(db, 2, 0));

    harness.transaction(|db| set_binary(db, 0, true));
    harness.advance(ms(1000));
    harness.transaction(|db| set_binary(db, 1, true));
    harness.advance(ms(999));
    harness.expect_nothing_sent();

    // both, at the hold of the first, with no wakeup but the core's own deadline
    harness.advance(ms(1));
    harness.expect_response(&unsolicited(1, iin1::RESTART, &g2v1_events(0..2)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    assert_eq!(harness.elapsed(), HOLD);
    harness.confirm_unsolicited(1, 0..2, empty_buffer_state());
}

/// Catches ignoring the count, counting each class on its own, counting the events of a class the
/// master didn't enable, and sending only when the count is reached exactly, which an update of
/// several events can step over
#[test]
fn the_count_of_the_enabled_classes_together_sends_before_the_hold() {
    let mut outstation = outstation(holding(hold_of(HOLD).or_count(count(3))));
    let mut harness = outstation.begin();
    harness.confirm_null_unsolicited();
    harness.test_request_response(
        &app_request(
            FunctionCode::EnableUnsolicited,
            0,
            &[header::CLASS_1, header::CLASS_2],
        ),
        &empty_response(0, 0),
    );
    harness.transaction(|db| {
        add_binary(db, 0, EventClass::Class1);
        add_binary(db, 1, EventClass::Class1);
        add_binary(db, 5, EventClass::Class2);
        for index in 10..13 {
            add_binary(db, index, EventClass::Class3);
        }
    });

    // three events in class 3, which isn't enabled, and one in class 1
    harness.transaction(|db| {
        for index in 10..13 {
            set_binary(db, index, true);
        }
        set_binary(db, 0, true);
    });
    harness.expect_nothing_sent();
    // one less than the count, in two classes
    harness.transaction(|db| set_binary(db, 5, true));
    harness.expect_nothing_sent();

    harness.transaction(|db| set_binary(db, 1, true));
    let class_3_left = iin1::RESTART | iin1::CLASS_3;
    harness.expect_response(&unsolicited(
        1,
        class_3_left,
        &g2v1_of(&[(0, true), (5, true), (1, true)]),
    ));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    assert_eq!(harness.elapsed(), Duration::ZERO);
    let class_3_binaries = || buffer_state(3, EventClass::Class3, PointType::BinaryInput);
    harness.confirm_unsolicited(1, 3..6, class_3_binaries());

    // one update from none to more than the count
    harness.transaction(|db| {
        set_binary(db, 0, false);
        set_binary(db, 1, false);
        set_binary(db, 5, false);
        set_binary(db, 0, true);
    });
    harness.expect_response(&unsolicited(
        2,
        class_3_left,
        &g2v1_of(&[(0, false), (1, false), (5, false), (0, true)]),
    ));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(2)]);
    assert_eq!(harness.elapsed(), Duration::ZERO);
    harness.confirm_unsolicited(2, 6..10, class_3_binaries());
}

/// Catches a hold for each response of a batch that doesn't fit one, and the batch's deadline
/// carried over to the next batch, which would send its first event as soon as the last response
/// is confirmed
#[test]
fn the_leftovers_of_a_batch_go_after_each_confirm_and_the_next_batch_waits_a_hold() {
    const EVENTS: u16 = 2 * EVENTS_IN_MIN_FRAGMENT + 40;
    let config = holding(hold_of(HOLD)).unsolicited_buffer_size(BufferSize::min());
    let events = EventBufferConfig::all_classes(5).max_class_1(EVENTS + 1);
    let mut outstation =
        TestOutstation::with_database(without_keep_alive(config), DatabaseConfig::new(events));
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| add_binaries(db, EVENTS + 1, EVENTS));
    harness.advance(HOLD);

    let first = EVENTS_IN_MIN_FRAGMENT;
    let second = 2 * EVENTS_IN_MIN_FRAGMENT;
    let more = iin1::RESTART | iin1::CLASS_1;
    harness.expect_response(&unsolicited(1, more, &g2v1_events(0..first)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

    // each next response goes when the last is confirmed
    harness.advance(ms(500));
    harness.confirm_unsolicited(
        1,
        0..u64::from(first),
        class_1_binaries(usize::from(EVENTS - first)),
    );
    harness.expect_response(&unsolicited(2, more, &g2v1_events(first..second)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(2)]);
    harness.advance(ms(500));
    harness.confirm_unsolicited(
        2,
        u64::from(first)..u64::from(second),
        class_1_binaries(usize::from(EVENTS - second)),
    );
    harness.expect_response(&unsolicited(3, iin1::RESTART, &g2v1_events(second..EVENTS)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(3)]);

    // A new event in the last response's confirm wait, at 3 s, waits its own hold. After the
    // confirm, an idle poll would end a deadline left behind, so only an event that arrives
    // before it could be sent at that deadline
    harness.transaction(|db| set_binary(db, EVENTS, true));
    harness.advance(ms(500));
    harness.confirm_unsolicited(3, u64::from(second)..u64::from(EVENTS), class_1_binaries(1));
    harness.advance(ms(1499));
    harness.expect_nothing_sent();
    harness.advance(ms(1));
    assert_eq!(harness.elapsed(), Duration::from_secs(5));
    harness.expect_response(&unsolicited(
        4,
        iin1::RESTART,
        &g2v1_events(EVENTS..EVENTS + 1),
    ));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(4)]);
    let id = u64::from(EVENTS);
    harness.confirm_unsolicited(4, id..id + 1, empty_buffer_state());
}

/// Catches the leftovers of a batch the count released waiting for the batch's hold to expire,
/// instead of going right after the confirm
#[test]
fn the_leftovers_of_a_batch_the_count_released_go_after_the_confirm() {
    const EVENTS: u16 = EVENTS_IN_MIN_FRAGMENT + 1;
    let config =
        holding(hold_of(HOLD).or_count(count(EVENTS))).unsolicited_buffer_size(BufferSize::min());
    let events = EventBufferConfig::all_classes(5).max_class_1(EVENTS);
    let mut outstation =
        TestOutstation::with_database(without_keep_alive(config), DatabaseConfig::new(events));
    let mut harness = outstation.begin_unsolicited();

    // the count, reached at once, which the first response can't carry
    harness.transaction(|db| add_binaries(db, EVENTS, EVENTS));
    let first = EVENTS_IN_MIN_FRAGMENT;
    harness.expect_response(&unsolicited(
        1,
        iin1::RESTART | iin1::CLASS_1,
        &g2v1_events(0..first),
    ));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    assert_eq!(harness.elapsed(), Duration::ZERO);

    // confirmed at 0.5 s, before the hold expires at 2 s
    harness.advance(ms(500));
    harness.confirm_unsolicited(1, 0..u64::from(first), class_1_binaries(1));
    harness.expect_response(&unsolicited(2, iin1::RESTART, &g2v1_events(first..EVENTS)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(2)]);
    harness.confirm_unsolicited(2, u64::from(first)..u64::from(EVENTS), empty_buffer_state());
}

/// Catches a hold after a failed series' retry delay, which the first series, with fewer events
/// than the count, would wait at the end of the delay, and the count ending a retry delay early,
/// which the second series' events reach during it
#[test]
fn the_series_after_a_retry_delay_goes_when_the_delay_ends() {
    let config = holding(hold_of(HOLD).or_count(count(3)))
        .max_unsolicited_retries(Some(0))
        .unsolicited_retry_delay(Period::saturating(Duration::from_secs(7)));
    let mut outstation = outstation(config);
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| add_binaries(db, 3, 0));

    harness.transaction(|db| set_binary(db, 0, true));
    harness.advance(HOLD);
    harness.expect_response(&unsolicited(1, iin1::RESTART, &g2v1_events(0..1)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    // the confirm timeout, with no retry: the retry delay ends at 14 s
    harness.advance(Duration::from_secs(5));
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);

    // fewer events than the count
    harness.advance(Duration::from_secs(1));
    harness.transaction(|db| set_binary(db, 1, true));
    harness.advance(ms(5999));
    harness.expect_nothing_sent();
    harness.advance(ms(1));
    harness.expect_response(&unsolicited(2, iin1::RESTART, &g2v1_events(0..2)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(2)]);
    assert_eq!(harness.elapsed(), Duration::from_secs(14));
    // and again: the next retry delay ends at 26 s
    harness.advance(Duration::from_secs(5));
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(2, false)]);

    // the count reached during the delay
    harness.advance(Duration::from_secs(1));
    harness.transaction(|db| set_binary(db, 2, true));
    harness.advance(ms(5999));
    harness.expect_nothing_sent();
    harness.advance(ms(1));
    harness.expect_response(&unsolicited(3, iin1::RESTART, &g2v1_events(0..3)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(3)]);
    assert_eq!(harness.elapsed(), Duration::from_secs(26));
    harness.confirm_unsolicited(3, 0..3, empty_buffer_state());
}

/// Catches a stale deadline: after a READ takes the held events in one response, one that arrives
/// in its confirm wait goes one hold after it arrived, not at the deadline of the events read. One
/// that arrives while a READ of several responses is still taking them may go at their deadline,
/// which `UnsolicitedHold` allows
#[test]
fn an_event_after_a_read_took_the_held_ones_in_one_response_starts_a_new_hold() {
    let mut outstation = outstation(holding(hold_of(HOLD)));
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| add_binaries(db, 2, 0));

    harness.transaction(|db| set_binary(db, 0, true));
    harness.advance(ms(500));
    harness.test_request_response(&read_class_1(1), &g2v1_response(1, iin1::RESTART, 0, 0..1));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);
    // in the READ's confirm wait, at 1 s
    harness.advance(ms(500));
    harness.transaction(|db| set_binary(db, 1, true));
    harness.advance(ms(500));
    harness.confirm_solicited(1, 0..1, class_1_binaries(1));

    // nothing at 2 s, the deadline of the event read
    harness.advance(ms(1499));
    harness.expect_nothing_sent();
    harness.advance(ms(1));
    harness.expect_response(&unsolicited(1, iin1::RESTART, &g2v1_events(1..2)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    assert_eq!(harness.elapsed(), Duration::from_secs(3));
    harness.confirm_unsolicited(1, 1..2, empty_buffer_state());
}

/// Catches a hold restarted when a READ takes some of the held events: the ones it leaves go at
/// the deadline of the batch
#[test]
fn a_read_of_part_of_the_held_events_leaves_the_deadline() {
    let mut outstation = outstation(holding(hold_of(HOLD)));
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| {
        add_binary(db, 0, EventClass::Class1);
        add_binary(db, 1, EventClass::Class2);
    });

    harness.transaction(|db| {
        set_binary(db, 0, true);
        set_binary(db, 1, true);
    });
    harness.advance(ms(500));
    harness.test_request_response(
        &read_class_1(1),
        &g2v1_response(1, iin1::RESTART | iin1::CLASS_2, 0, 0..1),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);
    harness.advance(ms(500));
    harness.confirm_solicited(
        1,
        0..1,
        buffer_state(1, EventClass::Class2, PointType::BinaryInput),
    );

    harness.advance(ms(999));
    harness.expect_nothing_sent();
    harness.advance(ms(1));
    harness.expect_response(&unsolicited(1, iin1::RESTART, &g2v1_events(1..2)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    assert_eq!(harness.elapsed(), HOLD);
    harness.confirm_unsolicited(1, 1..2, empty_buffer_state());
}

/// Catches a hold that starts late, when the unsolicited confirm wait ends, for an event that
/// arrived during it
#[test]
fn an_event_in_the_unsolicited_confirm_wait_starts_its_hold_when_it_arrives() {
    let mut outstation = outstation(holding(hold_of(HOLD)));
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| add_binaries(db, 2, 0));

    harness.transaction(|db| set_binary(db, 0, true));
    harness.advance(HOLD);
    harness.expect_response(&unsolicited(1, iin1::RESTART, &g2v1_events(0..1)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

    // in the wait, at 3 s, and confirmed at 4 s
    harness.advance(ms(1000));
    harness.transaction(|db| set_binary(db, 1, true));
    harness.advance(ms(1000));
    harness.confirm_unsolicited(1, 0..1, class_1_binaries(1));

    harness.advance(ms(999));
    harness.expect_nothing_sent();
    harness.advance(ms(1));
    harness.expect_response(&unsolicited(2, iin1::RESTART, &g2v1_events(1..2)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(2)]);
    assert_eq!(harness.elapsed(), Duration::from_secs(5));
    harness.confirm_unsolicited(2, 1..2, empty_buffer_state());
}

/// Catches a hold left running when a DISABLE removes the classes of its events, which would
/// send them at its deadline after an ENABLE, less than a hold after the ENABLE
#[test]
fn a_disable_ends_the_hold_and_an_enable_starts_another() {
    let mut outstation = outstation(holding(hold_of(HOLD)));
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| add_binaries(db, 1, 0));

    harness.transaction(|db| set_binary(db, 0, true));
    harness.advance(ms(500));
    let events_left = iin1::RESTART | iin1::CLASS_1;
    harness.test_request_response(
        &disable_unsolicited(1, [true, true, true]),
        &solicited(1, false, events_left, 0),
    );
    harness.advance(ms(500));
    harness.test_request_response(
        &app_request(FunctionCode::EnableUnsolicited, 2, &[header::CLASS_1]),
        &solicited(2, false, events_left, 0),
    );

    // nothing at 2 s, the deadline of the first hold
    harness.advance(ms(1999));
    harness.expect_nothing_sent();
    harness.advance(ms(1));
    harness.expect_response(&unsolicited(1, iin1::RESTART, &g2v1_events(0..1)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    assert_eq!(harness.elapsed(), Duration::from_secs(3));
    harness.confirm_unsolicited(1, 0..1, empty_buffer_state());
}

/// Catches an expired hold kept when the event it held is too big for the response buffer, which
/// the core would report as a deadline already due at every poll, failing the harness's progress
/// budget
#[test]
fn an_event_too_big_for_the_response_at_the_hold_leaves_nothing_due() {
    let config = holding(hold_of(HOLD)).unsolicited_buffer_size(BufferSize::min());
    let mut outstation = outstation(config);
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| {
        db.add(0, Some(EventClass::Class1), OctetStringConfig::default());
        db.update(
            0,
            &OctetString::new(&[0xAA; 255]).unwrap(),
            UpdateOptions::default(),
        );
    });

    harness.advance(HOLD);
    harness.expect_nothing_sent();
    assert_eq!(harness.deadline(), None);
    harness.expect_silence_for(Duration::from_secs(10));
}

/// Catches sending at once when ENABLE names classes that already hold events
#[test]
fn an_enable_of_classes_with_events_starts_a_hold() {
    let mut outstation = outstation(holding(hold_of(HOLD)));
    let mut harness = outstation.begin();
    harness.confirm_null_unsolicited();
    harness.transaction(|db| add_binaries(db, 1, 1));

    harness.advance(ms(1000));
    harness.test_request_response(
        ENABLE_UNSOLICITED_SEQ_0,
        &solicited(0, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
    harness.advance(ms(1999));
    harness.expect_nothing_sent();
    harness.advance(ms(1));
    harness.expect_response(&unsolicited(1, iin1::RESTART, &g2v1_events(0..1)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    assert_eq!(harness.elapsed(), Duration::from_secs(3));
    harness.confirm_unsolicited(1, 0..1, empty_buffer_state());
}

/// Catches one outstation's hold used for the channel, and a channel that waits only for the
/// first outstation's deadline: the second sends at its own hold while the first awaits a confirm
#[test]
fn outstations_on_a_channel_send_at_their_own_holds() {
    const A: u16 = 10;
    const B: u16 = 20;
    let station = |address, hold| {
        OutstationConfig::new(EndpointAddress::raw(address))
            .support_unsolicited(true)
            .unsolicited_hold(Some(hold_of(hold)))
    };
    let mut outstation = TestOutstation::with_outstations(
        ChannelConfig::default().keep_alive(None),
        OutstationTransport::stream(LinkErrorMode::Close),
        &[
            (station(A, HOLD), default_database()),
            (station(B, Duration::from_secs(3)), default_database()),
        ],
    );
    let mut harness = outstation.begin();
    for station in [A, B] {
        harness.expect_response_from(station, &null_unsolicited(0));
        harness.check_events_of(station, &[Event::EnterUnsolicitedConfirmWait(0)]);
    }
    for station in [A, B] {
        harness.send_to(station, &unsolicited_confirm(0));
        harness.check_events_of(station, &[Event::UnsolicitedConfirmReceived(0)]);
        harness.send_to(station, ENABLE_UNSOLICITED_SEQ_0);
        harness.expect_response_from(station, &empty_response(0, 0));
        harness.transaction_on(station, add_binary_event);
    }

    let response = unsolicited(1, iin1::RESTART, &g2v1_events(0..1));
    harness.advance(HOLD);
    harness.expect_response_from(A, &response);
    harness.check_events_of(A, &[Event::EnterUnsolicitedConfirmWait(1)]);
    harness.advance(ms(999));
    harness.expect_nothing_sent();
    harness.advance(ms(1));
    harness.expect_response_from(B, &response);
    harness.check_events_of(B, &[Event::EnterUnsolicitedConfirmWait(1)]);

    for station in [A, B] {
        harness.send_to(station, &unsolicited_confirm(1));
        harness.check_events_of(
            station,
            &[
                Event::UnsolicitedConfirmReceived(1),
                Event::BeginConfirm,
                Event::Cleared(0),
                Event::EndConfirm(empty_buffer_state()),
            ],
        );
    }
}
