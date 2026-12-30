// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Unsolicited responses: the classes the master enables and disables, a series of fragments
//! from one update, an event buffer overflow during the confirm wait, an unsolicited build that
//! writes nothing, requests in the confirm wait that leave the response to be retried, and a
//! malformed READ there, which is held until the wait ends instead

use core::time::Duration;

use crate::app::generated::prefixed::PrefixedVariation;
use crate::app::measurement::*;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::{ObjectHeader, ParsedFragment};
use crate::app::{BufferSize, FunctionCode, Timestamp};
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::PointType;
use crate::outstation::database::*;
use crate::outstation::tests::harness::*;
use crate::outstation::traits::BroadcastAction;
use crate::util::test_support::named_case;

/// the default confirm timeout
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(5);

/// longer than the confirm timeout plus the unsolicited retry delay, and shorter than the keep-alive
/// timeout, so any unsolicited response the outstation would send goes out within it
const UNSOLICITED_SILENCE: Duration = Duration::from_secs(30);

/// Catches a class enabled or disabled by a request that names another: with class 1 disabled
/// for unsolicited responses and class 2 enabled, a class 1 event isn't reported in an
/// unsolicited response, and a class 2 event is reported on its own
#[test]
fn unsolicited_responses_report_only_the_enabled_classes() {
    type Enable = fn(&mut CoreHarness);
    let cases: [(&str, Enable); 2] = [
        ("all enabled, then class 1 disabled", |harness| {
            harness.enable_unsolicited();
            harness.test_request_response(
                &disable_unsolicited(1, [true, false, false]),
                &empty_response(1, 0),
            );
        }),
        ("class 2 enabled", |harness| {
            harness.test_request_response(ENABLE_UNSOLICITED_CLASS_2_SEQ_0, &empty_response(0, 0));
        }),
    ];

    for (case, enable) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_unsolicited_config());
            let mut harness = outstation.begin();
            harness.confirm_null_unsolicited();
            enable(&mut harness);

            harness.transaction(|db| {
                db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
                db.add(1, Some(EventClass::Class2), BinaryInputConfig::default());
                set_binary(db, 0, true);
            });
            harness.expect_silence_for(UNSOLICITED_SILENCE);

            harness.transaction(|db| set_binary(db, 1, true));
            // IIN1.1 for the class 1 event, and the class 2 event at index 1
            harness.expect_response(&unsolicited(
                1,
                iin1::RESTART | iin1::CLASS_1,
                &g2v1_events(1..2),
            ));
            harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
        });
    }
}

/// the sequence number of an unsolicited response of g32v1 events, the point indices of the
/// events it carries, and whether its IIN reports class 1 events it doesn't carry
fn g32v1_fragment(bytes: &[u8]) -> (u8, Vec<u64>, bool) {
    let response = ParsedFragment::parse(ParseOptions::default(), bytes)
        .unwrap()
        .to_response()
        .unwrap();
    let indices = match response.objects.unwrap().get_only_header().unwrap() {
        ObjectHeader::CountAndPrefix16(_, PrefixedVariation::Group32Var1(seq)) => {
            seq.iter().map(|prefix| u64::from(prefix.index)).collect()
        }
        x => panic!("Unexpected header: {x:?}"),
    };
    (
        response.header.control.seq.value(),
        indices,
        response.header.iin.iin1.class_1_events(),
    )
}

/// The events go out in a series of minimum fragments, each carrying the next events in order, and
/// the confirm of each fragment clears the events it carried, in order: catches an event sent or
/// cleared twice, skipped, or cleared by the confirm of another fragment
#[test]
fn events_of_one_update_are_sent_in_a_series_and_cleared_by_the_confirm_of_each_fragment() {
    const EVENTS: u16 = 1000;
    let mut config = get_default_unsolicited_config();
    config.unsolicited_buffer_size = BufferSize::min();
    let events = EventBufferConfig::all_classes(5).max_class_1(EVENTS + 1);
    let mut outstation = TestOutstation::with_database(config, DatabaseConfig::new(events));
    let mut harness = outstation.begin_unsolicited();

    harness.transaction(|db| {
        for i in 0..EVENTS {
            db.add(
                i,
                Some(EventClass::Class1),
                AnalogInputConfig {
                    s_var: StaticAnalogInputVariation::Group30Var1,
                    e_var: EventAnalogInputVariation::Group32Var1, // 5  bytes
                    deadband: AnalogDeadband::new(0.0).unwrap(),
                },
            );
        }
    });

    harness.transaction(|db| {
        let value = AnalogInput {
            value: 98.6,
            flags: Flags { value: 0 },
            time: None,
        };

        for i in 0..EVENTS {
            db.update(i, &value, UpdateOptions::detect_event());
        }
    });

    let total = u64::from(EVENTS);
    let mut cleared = 0;
    let mut fragments = 0;
    let mut more = true;
    while more {
        let (seq, indices, more_events) = g32v1_fragment(&harness.next_response());
        harness.check_events(&[Event::EnterUnsolicitedConfirmWait(seq)]);

        // each point has one event, and the events were created in the order of the indices
        let next = cleared + u64::try_from(indices.len()).unwrap();
        assert_eq!(indices, (cleared..next).collect::<Vec<_>>());
        let remaining = usize::try_from(total - next).unwrap();
        harness.confirm_unsolicited(
            seq,
            cleared..next,
            buffer_state(remaining, EventClass::Class1, PointType::AnalogInput),
        );

        cleared = next;
        fragments += 1;
        more = more_events;
    }

    assert_eq!(cleared, total);
    assert!(fragments > 10);
}

/// IIN2.3 is reported from the overflow until a confirm leaves room in the buffer, including when
/// a second overflow in the confirm wait evicts the event the response carried (which once caused
/// a subtract overflow in the event buffer)
#[test]
fn overflow_in_the_unsolicited_confirm_wait_is_reported_until_a_confirm_leaves_room() {
    let config = get_default_unsolicited_config();
    let database = DatabaseConfig::new(EventBufferConfig::all_classes(1));
    let mut outstation = TestOutstation::with_database(config, database);
    let mut harness = outstation.begin_unsolicited();

    fn generate_overflow(database: &mut Database) {
        database.update(
            0,
            &BinaryInput::new(true, Flags::ONLINE, Time::Synchronized(Timestamp::new(0))),
            UpdateOptions::default(),
        );
        database.update(
            0,
            &BinaryInput::new(false, Flags::ONLINE, Time::Synchronized(Timestamp::new(0))),
            UpdateOptions::default(),
        );
    }

    /// an unsolicited response with the restart IIN and EVENT_BUFFER_OVERFLOW, and one g2v1 event
    /// of binary input 0, false
    fn overflow_response(seq: u8) -> Vec<u8> {
        with_objects(
            [0xF0 | seq, 0x82, iin1::RESTART, iin2::EVENT_BUFFER_OVERFLOW],
            &g2v1_of(&[(0, false)]),
        )
    }

    harness.transaction(|database| {
        database.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    });
    harness.transaction(generate_overflow);
    harness.expect_response(&overflow_response(1));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

    harness.transaction(generate_overflow);

    // the second overflow evicted the event the response carried, so its confirm clears nothing,
    // and a new response carries the event left
    harness.confirm_unsolicited(1, 0..0, class_1_binaries(1));
    harness.expect_response(&overflow_response(2));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(2)]);
    harness.confirm_unsolicited(2, 3..4, empty_buffer_state());

    // the response to an integrity poll no longer reports the overflow
    harness.test_request_response(
        &read(&[
            header::CLASS_1,
            header::CLASS_2,
            header::CLASS_3,
            header::CLASS_0,
        ]),
        // binary input 0, false
        &with_objects(
            empty_response(0, 0),
            &[0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
    );
}

/// A malformed WRITE in the unsolicited confirm wait is answered at once and leaves the
/// unsolicited response, which is retried unchanged at the timeout and confirmed after it. Catches
/// a malformed request other than a READ held like a READ, which would stop the retry
#[test]
fn malformed_write_during_unsolicited_confirm_wait_leaves_the_unsolicited_response() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();
    let unsolicited = harness.send_unsolicited_event();

    // WRITE, seq == 1, g80v1 with a 1-byte start/stop qualifier but no start or stop
    harness.test_request_response(
        &[0xC1, 0x02, 80, 0x01, 0x00],
        &empty_response(1, iin2::PARAMETER_ERROR),
    );

    // the unsolicited response is retried unchanged
    harness.advance_to_next_deadline();
    harness.expect_response(&unsolicited);
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, true)]);

    // and its confirm is still accepted
    harness.confirm_unsolicited(1, 0..1, empty_buffer_state());
}

/// A READ whose objects don't parse in the unsolicited confirm wait is held like any READ there
/// (TB2015-002a rule 16) and answered with its error alone at the timeout, which sends no retry.
/// Catches a malformed READ answered at once, which lets the timeout retry the unsolicited
/// response, and the error of a header cut short reported as that of an unknown object, or the
/// reverse
#[test]
fn malformed_read_during_unsolicited_confirm_wait_is_answered_at_its_timeout_without_a_retry() {
    // (case, the READ with seq == 1, and the IIN2 of its answer)
    let cases: [(&str, &[u8], u8); 2] = [
        (
            "g1v2 with a 1-byte start/stop qualifier but no start or stop",
            &[0xC1, 0x01, 0x01, 0x02, 0x00],
            iin2::PARAMETER_ERROR,
        ),
        (
            "g1v99, which isn't an object",
            &[0xC1, 0x01, 0x01, 99, 0x06],
            iin2::OBJECT_UNKNOWN,
        ),
    ];
    for (case, request, iin2) in cases {
        named_case(case, || {
            let mut outstation =
                TestOutstation::with_database(get_default_unsolicited_config(), default_database());
            let mut harness = outstation.begin_unsolicited();
            harness.send_unsolicited_event();

            harness.test_request_no_response(request);

            // the event the unsolicited response carried is pending again
            harness.advance_to_next_deadline();
            harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);
            harness.expect_response(&solicited(1, false, iin1::RESTART | iin1::CLASS_1, iin2));
        });
    }
}

/// An unsolicited build that selects class 1 events but writes none of them, because the only one
/// can't fit in the unsolicited buffer, drops that one and leaves nothing selected for the next
/// READ
#[test]
fn read_after_an_unsolicited_build_that_wrote_nothing_reports_only_what_it_selects() {
    let mut config = get_default_unsolicited_config();
    config.unsolicited_buffer_size = BufferSize::min();
    let mut outstation = TestOutstation::new(config);
    let mut harness = outstation.begin();
    harness.confirm_null_unsolicited();

    harness.transaction(|db| {
        db.add(0, Some(EventClass::Class1), OctetStringConfig::default());
        db.add(0, Some(EventClass::Class2), BinaryInputConfig::default());
        db.update(
            0,
            &OctetString::new(&[0xAA; 255]).unwrap(),
            UpdateOptions::default(),
        );
        set_binary(db, 0, true);
    });

    // enable class 1 only, after which the unsolicited build selects the octet string event
    harness.test_request_response(
        &enable_unsolicited(0, [true, false, false]),
        &solicited(0, false, iin1::RESTART | iin1::CLASS_1 | iin1::CLASS_2, 0),
    );

    // a class 2 READ reports the binary event, and not the class 1 octet string, which is gone
    harness.test_request_response(
        &app_request(FunctionCode::Read, 1, &[header::CLASS_2]),
        &g2v1_response(1, iin1::RESTART, 0, 0..1),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);
}

/// A broadcast DISABLE_UNSOLICITED whose object header is cut short isn't processed, so it leaves
/// the unsolicited response's retries, at the time the response set
#[test]
fn broadcast_disable_unsolicited_with_bad_object_headers_leaves_the_retries() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();
    // the response with the event is sent at time zero
    let unsolicited = harness.send_unsolicited_event();

    // the class 1 object header is cut short
    harness.send_broadcast(BroadcastConfirmMode::NotRequired, &[0xC0, 0x15, 60, 2]);
    harness.check_events(&[Event::BroadcastReceived(
        FunctionCode::DisableUnsolicited,
        BroadcastAction::BadObjectHeaders,
    )]);

    harness.advance_to_next_deadline();
    harness.expect_response(&unsolicited);
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, true)]);
    assert_eq!(harness.elapsed(), CONFIRM_TIMEOUT);
}

/// TB2015-002a rule 15 stops the retries whichever object headers a DISABLE_UNSOLICITED has, so a
/// broadcast one that refused a header but disabled class 1 stops them, and the event isn't
/// reported unsolicited again. Catches retries stopped only by a broadcast reported processed, and
/// headers after a refused one left unprocessed
#[test]
fn broadcast_disable_unsolicited_with_a_refused_object_header_stops_the_retries() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();
    harness.send_unsolicited_event();

    // all binary inputs, which a DISABLE_UNSOLICITED doesn't support, then class 1
    harness.send_broadcast(
        BroadcastConfirmMode::NotRequired,
        &[0xC0, 0x15, 1, 0, 0x06, 60, 2, 0x06],
    );
    harness.check_events(&[Event::BroadcastReceived(
        FunctionCode::DisableUnsolicited,
        BroadcastAction::Refused,
    )]);

    harness.advance_to_next_deadline();
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);
    assert_eq!(harness.elapsed(), CONFIRM_TIMEOUT);
    harness.expect_silence_for(UNSOLICITED_SILENCE);
}

/// A broadcast DISABLE_UNSOLICITED rejected over budget isn't processed, so it leaves the
/// unsolicited response's retries. Catches an over-budget broadcast that stops them
#[test]
fn broadcast_disable_unsolicited_over_budget_leaves_the_retries() {
    let mut outstation = TestOutstation::with_database(
        get_default_unsolicited_config().max_non_read_headers(3),
        default_database(),
    );
    let mut harness = outstation.begin_unsolicited();
    let unsolicited = harness.send_unsolicited_event();

    // four class headers, one more than the budget allows
    let mut request = disable_unsolicited(0, [true, true, true]);
    request.extend_from_slice(&[60, 2, 0x06]);
    harness.send_broadcast(BroadcastConfirmMode::NotRequired, &request);
    harness.check_events(&[Event::BroadcastReceived(
        FunctionCode::DisableUnsolicited,
        BroadcastAction::OverBudget,
    )]);

    harness.advance_to_next_deadline();
    harness.expect_response(&unsolicited);
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, true)]);
    assert_eq!(harness.elapsed(), CONFIRM_TIMEOUT);
}
