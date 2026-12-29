// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Events that can't fit an empty fragment of the response being written, solicited or
//! unsolicited, are dropped, and the events selected after them still go. A fragment of the
//! smallest buffer, 249 bytes, has 245 bytes for objects: an octet string event takes 7 bytes
//! with its header and index, so one of 238 bytes fits and one of 239 doesn't.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "tests compute expected sizes"
)]

use core::time::Duration;

use crate::app::EventClasses;
use crate::app::measurement::OctetString;
use crate::app::{BufferSize, FunctionCode};
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::*;
use crate::outstation::tests::harness::*;
use crate::outstation::{ClassCount, PointType};
use crate::util::test_support::named_case;

/// the longest octet string event a fragment of the smallest buffer holds
const LONGEST_IN_MIN: usize = <BufferSize>::MIN - 4 - 7;

/// an outstation with unsolicited responses supported, its solicited and unsolicited fragments
/// `solicited` and `unsolicited` bytes, and room for `class_1` class 1 events
fn outstation(solicited: usize, unsolicited: usize, class_1: u16) -> TestOutstation {
    let mut config = get_default_unsolicited_config();
    config.session.solicited_buffer_size = BufferSize::saturating(solicited);
    config.unsolicited_buffer_size = BufferSize::saturating(unsolicited);
    held(config, class_1)
}

/// `config` with room for `class_1` class 1 events, on a channel without keep-alives, which would
/// break the silences
fn held(config: OutstationConfig, class_1: u16) -> TestOutstation {
    TestOutstation::with_database(
        without_keep_alive(config),
        DatabaseConfig::new(EventBufferConfig::all_classes(5).max_class_1(class_1)),
    )
}

/// the bytes of octet string `index` when it's `len` bytes long
fn octets(index: u16, len: usize) -> Vec<u8> {
    vec![0xA0 | index.to_le_bytes()[0]; len]
}

/// class 1 octet string `index`, updated to `len` bytes, which makes an event, and what the update
/// did to the event buffer
fn add_octet_event(db: &mut Database, index: u16, len: usize) -> UpdateInfo {
    db.add(
        index,
        Some(EventClass::Class1),
        OctetStringConfig::default(),
    );
    db.update(
        index,
        &OctetString::new(&octets(index, len)).unwrap(),
        UpdateOptions::default(),
    )
}

/// the g111 header and event of octet string `index`, `len` bytes long
fn g111_event(index: u16, len: usize) -> Vec<u8> {
    let mut bytes = vec![111, u8::try_from(len).unwrap(), 0x28, 1, 0];
    bytes.extend(index.to_le_bytes());
    bytes.extend(octets(index, len));
    bytes
}

/// a buffer with `octet_strings` and `binaries` class 1 events of those types
fn class_1_left(octet_strings: usize, binaries: usize) -> Remaining {
    let classes = ClassCount {
        num_class_1: octet_strings + binaries,
        ..ClassCount::default()
    };
    Remaining::new(classes, |t| match t {
        PointType::OctetString => octet_strings,
        PointType::BinaryInput => binaries,
        _ => 0,
    })
}

/// Catches an off-by-one at the boundary (dropping the 238-byte event that exactly fills the
/// fragment, or keeping a 239-byte one), stopping after one drop, a dropped event's bytes left in
/// the fragment, and the events after the drops reordered or lost
#[test]
fn consecutive_unsendable_events_are_dropped_and_the_next_fills_the_fragment() {
    let mut outstation = outstation(<BufferSize>::MIN, <BufferSize>::MIN, 5);
    let mut harness = outstation.begin();
    harness.confirm_null_unsolicited();
    harness.transaction(|db| {
        add_octet_event(db, 0, LONGEST_IN_MIN + 1);
        add_octet_event(db, 1, LONGEST_IN_MIN + 1);
        add_octet_event(db, 2, LONGEST_IN_MIN);
        add_binary_event(db);
    });

    harness.send_and_process(&read_class_1(0));
    let first = with_objects(
        response_header(FIR_CON, iin1::RESTART | iin1::CLASS_1, 0),
        &g111_event(2, LONGEST_IN_MIN),
    );
    assert_eq!(first.len(), <BufferSize>::MIN);
    harness.expect_response(&first);
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness.confirm_solicited(0, 2..3, class_1_left(0, 1));

    harness.expect_response(&with_objects(
        response_header(FIN_CON | 1, iin1::RESTART, 0),
        &g2v1_events(0..1),
    ));
    harness.confirm_solicited(1, 3..4, empty_buffer_state());
}

/// Catches dropping an event that fails only because the events before it filled the fragment,
/// removing it before it's tried in an empty fragment, and the wrong events cleared or left after
/// each confirm
#[test]
fn an_unsendable_event_after_others_waits_for_an_empty_fragment_before_it_is_dropped() {
    let mut outstation = outstation(<BufferSize>::MIN, <BufferSize>::MIN, 5);
    let mut harness = outstation.begin();
    harness.confirm_null_unsolicited();
    harness.transaction(|db| {
        add_binaries(db, 2, 1);
        add_octet_event(db, 0, 255);
        set_binary(db, 1, true);
    });

    harness.send_and_process(&read_class_1(0));
    harness.expect_response(&with_objects(
        response_header(FIR_CON, iin1::RESTART | iin1::CLASS_1, 0),
        &g2v1_events(0..1),
    ));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness.confirm_solicited(0, 0..1, class_1_left(1, 1));

    harness.expect_response(&with_objects(
        response_header(FIN_CON | 1, iin1::RESTART, 0),
        &g2v1_events(1..2),
    ));
    harness.confirm_solicited(1, 2..3, empty_buffer_state());
}

/// Catches an unsendable event kept (reported again by the next READ, or with its class's IIN),
/// a response that asks for a confirm or sets IIN2.2 when only unsendable events were selected,
/// and static data skipped after them
#[test]
fn a_read_of_only_unsendable_events_answers_without_them_and_goes_on_to_static_data() {
    let mut outstation = outstation(<BufferSize>::MIN, <BufferSize>::MIN, 5);
    let mut harness = outstation.begin();
    harness.confirm_null_unsolicited();
    harness.transaction(|db| {
        add_octet_event(db, 0, 255);
        db.add(0, None, BinaryInputConfig::default());
    });

    harness.test_request_response(&read_class_1(0), &empty_response(0, 0));
    harness.test_request_response(&read_class_1(1), &empty_response(1, 0));

    harness.transaction(|db| {
        db.update(
            0,
            &OctetString::new(&octets(1, 255)).unwrap(),
            UpdateOptions::default(),
        );
    });
    let binary = g1v2(0, 0);
    harness.test_request_response(
        &app_request(FunctionCode::Read, 2, &[header::CLASS_1, &binary]),
        &with_objects(empty_response(2, 0), &g1v2_values(0, &[RESTART_FLAG])),
    );
}

/// Catches judging an event against the smaller or the larger of the two response buffers,
/// rather than the buffer of the response that meets it first
#[test]
fn an_event_is_dropped_only_by_a_response_whose_buffer_it_cannot_fit() {
    let default = <BufferSize>::default().value();
    // (case, solicited size, unsolicited size, whether a READ meets the event first, whether the
    // event is delivered)
    let cases = [
        (
            "small solicited, READ first",
            <BufferSize>::MIN,
            default,
            true,
            false,
        ),
        (
            "small solicited, unsolicited first",
            <BufferSize>::MIN,
            default,
            false,
            true,
        ),
        (
            "small unsolicited, unsolicited first",
            default,
            <BufferSize>::MIN,
            false,
            false,
        ),
        (
            "small unsolicited, READ first",
            default,
            <BufferSize>::MIN,
            true,
            true,
        ),
    ];
    for (case, solicited, unsolicited, read_first, delivered) in cases {
        named_case(case, || {
            let mut outstation = outstation(solicited, unsolicited, 5);
            let mut harness = outstation.begin();
            harness.confirm_null_unsolicited();
            if read_first {
                harness.transaction(|db| add_octet_event(db, 0, 255));
                if delivered {
                    harness.test_request_response(
                        &read_class_1(0),
                        &with_objects(solicited_header(0, true), &g111_event(0, 255)),
                    );
                    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
                    harness.confirm_solicited(0, 0..1, empty_buffer_state());
                } else {
                    harness.test_request_response(&read_class_1(0), &empty_response(0, 0));
                }
                // nothing is left for unsolicited responses to send
                harness.enable_unsolicited_seq(1);
                harness.expect_silence_for(Duration::from_secs(10));
            } else {
                harness.enable_unsolicited();
                harness.transaction(|db| add_octet_event(db, 0, 255));
                if delivered {
                    harness.expect_unsolicited(1, iin1::RESTART, &g111_event(0, 255));
                    harness.confirm_unsolicited(1, 0..1, empty_buffer_state());
                }
                harness.expect_silence_for(Duration::from_secs(10));
                // nothing is left for a READ
                harness.test_request_response(&read_class_1(1), &empty_response(1, 0));
            }
        });
    }
}

/// Catches an unsolicited build that sends nothing when its first event is dropped, leaving the
/// events after it unsent, and a hold left running or due by the drop, which would send the next
/// event before a hold after it arrived
#[test]
fn a_held_unsolicited_response_drops_an_unsendable_event_and_sends_the_others() {
    let hold = Duration::from_secs(2);
    let mut config =
        get_default_unsolicited_config().unsolicited_hold(Some(unsolicited_hold(hold, None)));
    config.unsolicited_buffer_size = BufferSize::min();
    let mut outstation = held(config, 5);
    let mut harness = outstation.begin_unsolicited();

    harness.transaction(|db| {
        add_octet_event(db, 0, 255);
        add_binaries(db, 2, 2);
    });
    harness.expect_silence_for(hold - Duration::from_millis(1));
    harness.advance(Duration::from_millis(1));
    harness.expect_unsolicited(1, iin1::RESTART, &g2v1_events(0..2));

    // the unsendable event came first and was dropped in the same build, so nothing was left over:
    // an event that arrives before the confirm waits for a hold of its own
    harness.transaction(|db| set_binary(db, 0, false));
    harness.confirm_unsolicited(1, 1..3, class_1_left(0, 1));
    harness.expect_silence_for(hold - Duration::from_millis(1));
    harness.advance(Duration::from_millis(1));
    harness.expect_unsolicited(2, iin1::RESTART, &g2v1_of(&[(0, false)]));
    harness.confirm_unsolicited(2, 3..4, empty_buffer_state());
}

/// Catches a drop that erases the overflow of the event it evicted before any response reports it,
/// an overflow kept after it's reported with no class full, and a drop that leaves the class's
/// counts as they were (its IIN, and a full class that evicts the next event)
#[test]
fn a_dropped_event_frees_its_slot_and_the_overflow_is_reported_once() {
    let mut outstation = outstation(<BufferSize>::MIN, <BufferSize>::MIN, 1);
    let mut harness = outstation.begin();
    harness.confirm_null_unsolicited();

    harness.transaction(add_binary_event);
    assert_eq!(
        harness.transaction(|db| add_octet_event(db, 0, 255)),
        UpdateInfo::Overflow {
            created: 1,
            discarded: 0
        }
    );

    // the response that drops the octet string event reports the overflow, which ends it, since
    // the drop left the class with room
    harness.test_request_response(
        &read_class_1(1),
        &empty_response(1, iin2::EVENT_BUFFER_OVERFLOW),
    );

    // the next event takes the free slot, without evicting or overflowing
    harness.transaction(|db| set_binary(db, 0, false));
    harness.test_request_response(
        &read_class_1(2),
        &with_objects(solicited_header(2, true), &g2v1_of(&[(0, false)])),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(2)]);
    harness.confirm_solicited(2, 2..3, empty_buffer_state());
}

/// Catches an overflow erased by an unsolicited build that drops every event it selected and sends
/// nothing, which no response would then report
#[test]
fn an_unsolicited_build_that_drops_everything_leaves_the_overflow_to_the_next_response() {
    let mut outstation = outstation(<BufferSize>::default().value(), <BufferSize>::MIN, 1);
    let mut harness = outstation.begin_unsolicited();

    let update = harness.transaction(|db| {
        add_binary_event(db);
        add_octet_event(db, 0, 255)
    });
    assert_eq!(
        update,
        UpdateInfo::Overflow {
            created: 1,
            discarded: 0
        }
    );
    harness.expect_silence_for(Duration::from_secs(10));

    harness.test_request_response(
        &read_class_1(1),
        &empty_response(1, iin2::EVENT_BUFFER_OVERFLOW),
    );
    harness.test_request_response(&read_class_1(2), &empty_response(2, 0));
}

/// Catches a dropped leftover that holds back an event that arrived during the confirm wait: when
/// a held batch leaves the unsendable event over, the build after the confirm drops it and sends
/// the new event at once, as it would go with real leftovers
#[test]
fn a_dropped_leftover_lets_an_event_from_the_confirm_wait_go_after_the_confirm() {
    let hold = Duration::from_secs(2);
    let mut config =
        get_default_unsolicited_config().unsolicited_hold(Some(unsolicited_hold(hold, None)));
    config.unsolicited_buffer_size = BufferSize::min();
    let mut outstation = held(config, 5);
    let mut harness = outstation.begin_unsolicited();

    harness.transaction(|db| {
        add_binaries(db, 2, 1);
        add_octet_event(db, 0, 255);
    });
    harness.expect_silence_for(hold - Duration::from_millis(1));
    harness.advance(Duration::from_millis(1));
    harness.expect_unsolicited(1, iin1::RESTART | iin1::CLASS_1, &g2v1_events(0..1));

    harness.transaction(|db| set_binary(db, 1, true));
    harness.confirm_unsolicited(1, 0..1, class_1_left(1, 1));
    harness.expect_unsolicited(2, iin1::RESTART, &g2v1_of(&[(1, true)]));
    harness.confirm_unsolicited(2, 2..3, empty_buffer_state());
}

/// the header of a solicited response with sequence number `seq`, FIR and FIN, CON if `con`, and
/// only the restart IIN
fn solicited_header(seq: u8, con: bool) -> [u8; 4] {
    solicited(seq, con, iin1::RESTART, 0)
}

impl CoreHarness<'_> {
    /// Enable unsolicited responses for classes 1, 2 and 3 with sequence number `seq`
    fn enable_unsolicited_seq(&mut self, seq: u8) {
        self.test_request_response(
            &enable_unsolicited(seq, [true, true, true]),
            &empty_response(seq, 0),
        );
    }
}

/// The overflow is in a g80v1 object and still in the response header, which reports it once:
/// catches the object reporting the overflow, which ends an overflow that no full class sustains
/// before the header can carry it, and an object without it
#[test]
fn an_iin_object_shows_the_overflow_that_the_response_header_reports() {
    let mut outstation = outstation(<BufferSize>::default().value(), <BufferSize>::MIN, 1);
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| {
        add_binary_event(db);
        add_octet_event(db, 0, 255)
    });
    // the unsolicited build drops the octet string event, which no fragment can carry, and sends
    // nothing, leaving class 1 with room and the overflow unreported
    harness.expect_silence_for(Duration::from_secs(10));

    // g80v1, 8 to 15, and its object with a 2-byte start and stop
    let read_iin2 = |seq| app_request(FunctionCode::Read, seq, &[&[80, 1, 0x00, 8, 15]]);
    let object = |bits| [80, 1, 0x01, 8, 0, 15, 0, bits];
    harness.test_request_response(
        &read_iin2(1),
        &with_objects(
            empty_response(1, iin2::EVENT_BUFFER_OVERFLOW),
            &object(iin2::EVENT_BUFFER_OVERFLOW),
        ),
    );
    harness.test_request_response(
        &read_iin2(2),
        &with_objects(empty_response(2, 0), &object(0)),
    );
}

// catches an outstation that keeps an event selected after the confirm of the unsolicited response
// it didn't fit in: no response is in progress, so a discard must find it
#[test]
fn an_event_that_did_not_fit_a_confirmed_unsolicited_response_can_be_discarded() {
    let mut outstation = outstation(<BufferSize>::default().value(), <BufferSize>::MIN, 5);
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| {
        add_octet_event(db, 0, 200);
        add_octet_event(db, 1, 200);
    });
    harness.expect_unsolicited(1, iin1::RESTART | iin1::CLASS_1, &g111_event(0, 200));
    // otherwise the next unsolicited response selects the event again
    harness.test_request_response(
        &disable_unsolicited(1, [true; 3]),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
    harness.confirm_unsolicited(1, 0..1, class_1_left(1, 0));

    let discarded = harness.transaction(|db| db.discard_unselected_events(EventClasses::all()));
    assert_eq!(discarded.num_class_1, 1);
}

/// Catches a discard that ends an overflow no response has reported: the unsolicited build drops
/// the event left after an eviction, so the buffer has room and there is nothing to discard
#[test]
fn a_discard_leaves_an_unreported_overflow_for_the_next_response() {
    let mut outstation = outstation(<BufferSize>::default().value(), <BufferSize>::MIN, 1);
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| {
        add_binary_event(db);
        add_octet_event(db, 0, 255)
    });
    harness.expect_silence_for(Duration::from_secs(10));

    let discarded = harness.transaction(|db| db.discard_unselected_events(EventClasses::all()));
    assert_eq!(discarded, ClassCount::default());
    harness.test_request_response(
        &read_class_1(1),
        &empty_response(1, iin2::EVENT_BUFFER_OVERFLOW),
    );
    harness.test_request_response(&read_class_1(2), &empty_response(2, 0));
}
