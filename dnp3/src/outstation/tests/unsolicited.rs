// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Unsolicited responses: the READs and controls the outstation receives while one waits for its
//! confirm, the classes the master enables and disables, and series that take many fragments

use std::time::Duration;

use crate::app::gen::prefixed::PrefixedVariation;
use crate::app::measurement::*;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::{ObjectHeader, ParsedFragment};
use crate::app::{BufferSize, FunctionCode, Timestamp};
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::*;
use crate::outstation::tests::harness::core_harness::{new_harness, new_harness_with, CoreHarness};
use crate::outstation::tests::harness::*;
use crate::outstation::traits::{BroadcastAction, OperateType};
use crate::util::test_support::named_case;

/// the unsolicited response with sequence 1 that carries binary input 0's event
fn unsolicited_event() -> Vec<u8> {
    unsolicited(1, iin1::RESTART, &g2v1_events(0..1))
}

/// the solicited response that carries binary input 0's event, with CON
fn solicited_event(seq: u8) -> Vec<u8> {
    with_objects(solicited(seq, true, iin1::RESTART, 0), &g2v1_events(0..1))
}

/// g1v1 of binary input 0, which is true, with a 2-byte start and stop
const G1V1_0_TRUE: &[u8] = &[0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01];

/// the response to READ class 0 with `iin1`
fn class_0_response(seq: u8, iin1: u8) -> Vec<u8> {
    with_objects(solicited(seq, false, iin1, 0), G1V1_0_TRUE)
}

const CONFIRM_TIMEOUT: Duration = OutstationConfig::DEFAULT_CONFIRM_TIMEOUT;

/// confirm the null unsolicited response, enable unsolicited responses, and send binary input 0's
/// event in an unsolicited response that waits for its confirm
fn send_unsolicited_event(harness: &mut CoreHarness) {
    harness.confirm_null_unsolicited();
    harness.enable_unsolicited();

    harness.transaction(add_binary_event);
    harness.expect_response(&unsolicited_event());
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
}

#[test]
fn defers_read_during_unsol_confirm_wait() {
    let mut harness = new_harness(get_default_unsolicited_config());
    send_unsolicited_event(&mut harness);

    harness.send_and_process(&read_class_0(0));
    harness.expect_no_response();

    // answered once the confirm ends the wait, from the events left
    harness.send_and_process(&unsolicited_confirm(1));
    harness.expect_response(&class_0_response(0, iin1::RESTART));
    harness.check_events(&[
        Event::UnsolicitedConfirmReceived(1),
        Event::BeginConfirm,
        Event::Cleared(0),
        Event::EndConfirm(empty_buffer_state()),
    ]);
}

/// The READ is answered when the wait times out, with the class 1 event back in the buffer.
/// Catches a deferred READ that loses the IIN2 bits its headers set
#[test]
fn deferred_read_is_answered_when_the_unsolicited_confirm_wait_times_out() {
    // (case, the READ's objects, the response's IIN2 and objects)
    let cases: [(&str, &[u8], u8, &[u8]); 3] = [
        ("class 0", &[60, 1, 0x06], 0, G1V1_0_TRUE),
        (
            "g3v0, which has no points",
            &[3, 0, 0x06],
            iin2::OBJECT_UNKNOWN,
            &[],
        ),
        (
            "g13v1, which can't be read",
            &[13, 1, 0x06],
            iin2::OBJECT_UNKNOWN,
            &[],
        ),
    ];

    for (case, objects, iin2, response) in cases {
        named_case(case, || {
            let mut harness = new_harness(get_default_unsolicited_config());
            send_unsolicited_event(&mut harness);

            harness.send_and_process(&with_objects([0xC0, 0x01], objects));
            harness.expect_no_response();

            harness.advance_to_next_deadline();
            harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);
            harness.expect_response(&with_objects(
                solicited(0, false, iin1::RESTART | iin1::CLASS_1, iin2),
                response,
            ));
        });
    }
}

#[test]
fn deferred_read_with_more_headers_than_the_limit_sets_parameter_error() {
    let mut harness = new_harness(get_default_unsolicited_config());
    send_unsolicited_event(&mut harness);

    // a read of class 0 in one more header than the default limit, which will be deferred
    let mut request = vec![0xC0, 0x01];
    for _ in 0..=DatabaseConfig::DEFAULT_MAX_READ_SELECTION {
        request.extend_from_slice(&[60, 1, 0x06]);
    }
    harness.send_and_process(&request);
    harness.expect_no_response();

    harness.advance_to_next_deadline();
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);
    // the class 1 event is still pending, and IIN2.2, ahead of the binary point
    let response = harness.expect_write();
    assert_eq!(
        response.get(..4),
        Some(
            solicited(
                0,
                false,
                iin1::RESTART | iin1::CLASS_1,
                iin2::PARAMETER_ERROR
            )
            .as_slice()
        )
    );
}

/// a single unsolicited response that isn't retried, with a retry delay that outlasts the test
fn config_with_one_unsolicited_attempt() -> OutstationConfig {
    let mut config = get_default_unsolicited_config();
    config.max_unsolicited_retries = Some(0);
    config.unsolicited_retry_delay = Duration::from_secs(3600);
    config
}

#[test]
fn read_during_unsolicited_retry_delay_reports_unconfirmed_events() {
    let mut harness = new_harness(config_with_one_unsolicited_attempt());
    send_unsolicited_event(&mut harness);
    harness.advance_to_next_deadline();
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);

    // the event is still pending
    harness.test_request_response(
        &delay_measure(0),
        &with_objects(
            solicited(0, false, iin1::RESTART | iin1::CLASS_1, 0),
            &[0x34, 0x02, 0x07, 0x01, 0x00, 0x00],
        ),
    );
    harness.test_request_response(
        &read_class_0(1),
        &class_0_response(1, iin1::RESTART | iin1::CLASS_1),
    );
    // and a class 1 READ reports it again
    harness.test_request_response(&read_class_1(1), &solicited_event(1));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);
}

/// No null unsolicited response comes first, and ENABLE UNSOLICITED is refused
#[test]
fn unsolicited_responses_are_off_by_default() {
    let mut harness = new_harness(get_library_default_config());
    harness.test_request_response(
        ENABLE_UNSOLICITED_SEQ_0,
        &empty_response(0, iin2::NO_FUNC_CODE_SUPPORT),
    );
}

#[test]
fn read_after_disable_unsolicited_during_confirm_wait_reports_unconfirmed_events() {
    let mut harness = new_harness(get_default_unsolicited_config());
    send_unsolicited_event(&mut harness);

    harness.test_request_response(&disable_unsolicited(0, [true; 3]), &empty_response(0, 0));

    // the READ is deferred until the wait times out, without a retry
    harness.send_and_process(&read_class_1(1));
    harness.expect_no_response();
    harness.advance_to_next_deadline();
    harness.expect_response(&solicited_event(1));
    harness.check_events(&[
        Event::UnsolicitedConfirmTimeout(1, false),
        Event::EnterSolicitedConfirmWait(1),
    ]);

    // the event is cleared once the master confirms the response that delivered it
    harness.send_and_process(&confirm(1));
    harness.check_events(&[
        Event::SolicitedConfirmReceived(1),
        Event::BeginConfirm,
        Event::Cleared(0),
        Event::EndConfirm(empty_buffer_state()),
    ]);
    harness.test_request_response(&read_class_1(2), &empty_response(2, 0));
}

/// a new event at binary input 0 with `value`
fn update_binary_event(db: &mut Database, value: bool) {
    db.update(
        0,
        &BinaryInput::new(value, Flags::ONLINE, Time::synchronized(0)),
        UpdateOptions::default(),
    );
}

/// a class 1 READ reports both class 1 events, and its confirm clears them
fn read_and_confirm_two_class_1_events(harness: &mut CoreHarness) {
    // binary input 0 true, then false
    let events = [
        0x02, 0x01, 0x28, 0x02, 0x00, 0x00, 0x00, 0x81, 0x00, 0x00, 0x01,
    ];
    harness.test_request_response(
        &read_class_1(1),
        &with_objects(solicited(1, true, iin1::RESTART, 0), &events),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);

    harness.send_and_process(&confirm(1));
    harness.check_events(&[
        Event::SolicitedConfirmReceived(1),
        Event::BeginConfirm,
        Event::Cleared(0),
        Event::Cleared(1),
        Event::EndConfirm(empty_buffer_state()),
    ]);
}

/// longer than the confirm timeout plus the unsolicited retry delay, and shorter than the keep-alive
/// timeout, so any unsolicited response the outstation would send goes out within it
const UNSOLICITED_SILENCE: Duration = Duration::from_secs(30);

#[test]
fn handles_disable_unsolicited_during_unsolicited_confirm_wait() {
    let mut harness = new_harness(get_default_unsolicited_config());
    send_unsolicited_event(&mut harness);

    harness.test_request_response(&disable_unsolicited(0, [true; 3]), &empty_response(0, 0));

    // neither the unconfirmed event nor a new one is reported in an unsolicited response: the
    // wait times out without a retry
    harness.transaction(|db| update_binary_event(db, false));
    harness.advance_to_next_deadline();
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);
    harness.expect_silence(UNSOLICITED_SILENCE);

    // both are still there for a READ
    read_and_confirm_two_class_1_events(&mut harness);
}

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
            let mut harness = new_harness(get_default_unsolicited_config());
            harness.confirm_null_unsolicited();
            enable(&mut harness);

            harness.transaction(|db| {
                db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
                db.add(1, Some(EventClass::Class2), BinaryInputConfig::default());
                update_binary_event(db, true);
            });
            harness.expect_silence(UNSOLICITED_SILENCE);

            harness.transaction(|db| {
                db.update(
                    1,
                    &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
                    UpdateOptions::default(),
                )
            });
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

/// a SELECT of g41v2 index 7 with sequence 1
fn select_seq1(harness: &mut CoreHarness) {
    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 1, 7),
        &g41v2_response(1, status::SUCCESS),
    );
    harness.check_events(&selected());
}

/// the OPERATE that matches [`select_seq1`], answered with `status`
fn operate_seq2(harness: &mut CoreHarness, status: u8) {
    harness.test_request_response(
        &g41v2_control(FunctionCode::Operate, 2, 7),
        &g41v2_response(2, status),
    );
}

/// IEEE 1815-2012 4.4.4 Table 4-9: the master's CONFIRM of an unsolicited response isn't a
/// request, so it doesn't end the selection (#501)
#[test]
fn unsolicited_confirm_between_select_and_operate_keeps_the_selection() {
    let mut harness = new_harness(get_default_unsolicited_config());
    harness.confirm_null_unsolicited();
    harness.enable_unsolicited();

    select_seq1(&mut harness);
    harness.transaction(add_binary_event);
    harness.expect_response(&unsolicited_event());
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    harness.send_and_process(&unsolicited_confirm(1));
    harness.check_events(&[
        Event::UnsolicitedConfirmReceived(1),
        Event::BeginConfirm,
        Event::Cleared(0),
        Event::EndConfirm(empty_buffer_state()),
    ]);

    operate_seq2(&mut harness, status::SUCCESS);
    harness.check_events(&operated(OperateType::SelectBeforeOperate));
}

#[test]
fn operate_during_unsolicited_confirm_wait_uses_the_selection() {
    let mut harness = new_harness(get_default_unsolicited_config());
    harness.confirm_null_unsolicited();
    harness.enable_unsolicited();

    select_seq1(&mut harness);
    harness.transaction(add_binary_event);
    harness.expect_response(&unsolicited_event());
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

    operate_seq2(&mut harness, status::SUCCESS);
    harness.check_events(&operated(OperateType::SelectBeforeOperate));
}

#[test]
fn select_during_unsolicited_confirm_wait_can_be_retried_and_operated() {
    let mut harness = new_harness(get_default_unsolicited_config());
    send_unsolicited_event(&mut harness);

    select_seq1(&mut harness);

    // the retry of the SELECT repeats its response and keeps the selection
    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 1, 7),
        &g41v2_response(1, status::SUCCESS),
    );

    operate_seq2(&mut harness, status::SUCCESS);
    harness.check_events(&operated(OperateType::SelectBeforeOperate));
}

/// a deferred READ ends the selection, and a retry of the SELECT after it repeats the SELECT's
/// response without selecting again
#[test]
fn select_retry_after_a_deferred_read_does_not_restore_the_selection() {
    let mut harness = new_harness(get_default_unsolicited_config());
    harness.confirm_null_unsolicited();
    harness.enable_unsolicited();

    select_seq1(&mut harness);
    harness.transaction(add_binary_event);
    harness.expect_response(&unsolicited_event());
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

    // a READ that is deferred
    harness.send_and_process(&read_class_0(5));
    harness.expect_no_response();

    // the retry of the SELECT repeats its response
    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 1, 7),
        &g41v2_response(1, status::SUCCESS),
    );

    operate_seq2(&mut harness, status::NO_SELECT);
}

#[test]
fn sends_unsolicited_from_one_update() {
    let mut config = get_default_unsolicited_config();
    config.unsolicited_buffer_size = BufferSize::min();
    let events = EventBufferConfig::all_types(5).max_analog(1001);
    let mut harness = new_harness_with(config, DatabaseConfig::new(events));
    harness.confirm_null_unsolicited();
    harness.enable_unsolicited();

    harness.transaction(|db| {
        for i in 0..1000 {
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

        for i in 0..1000 {
            db.update(i, &value, UpdateOptions::detect_event());
        }
    });

    let mut total_fragments: usize = 0;
    let mut total_events = 0;

    loop {
        let rx = harness.expect_write();
        let response = ParsedFragment::parse(ParseOptions::default(), &rx)
            .unwrap()
            .to_response()
            .unwrap();
        let mut num_events = 0;
        match response.objects.unwrap().get_only_header().unwrap() {
            ObjectHeader::CountAndPrefix16(_, PrefixedVariation::Group32Var1(seq)) => {
                num_events += seq.iter().count()
            }
            x => panic!("Unexpected header: {x:?}"),
        }

        total_fragments += 1;
        total_events += num_events;

        // confirm the fragment
        let confirm = unsolicited_confirm(response.header.control.seq.value());
        harness.send_and_process(&confirm);

        // terminate when the outstation indicates there are no more events
        if !response.header.iin.iin1.get_class_1_events() {
            break;
        }
    }

    assert_eq!(total_events, 1000);
    assert!(total_fragments > 10);
    // each event is cleared once, by the confirm of the fragment that carried it
    let cleared = harness
        .drain_events()
        .into_iter()
        .filter(|event| matches!(event, Event::Cleared(_)))
        .count();
    assert_eq!(cleared, 1000);
}

#[test]
fn buffer_overflow_issue() {
    let config = get_default_unsolicited_config();
    let database = DatabaseConfig::new(EventBufferConfig::all_types(1));
    let mut harness = new_harness_with(config, database);
    harness.confirm_null_unsolicited();
    harness.enable_unsolicited();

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
            &[0x02, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01],
        )
    }

    harness.transaction(|database| {
        database.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    });
    harness.transaction(generate_overflow);
    harness.expect_response(&overflow_response(1));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

    // THIS USED TO GENERATE A SUBTRACT OVERFLOW IN THE EVENT BUFFER (the panic occurred in the next line)
    harness.transaction(generate_overflow);

    // the second overflow evicted the event the response carried, so its confirm clears nothing,
    // and a new response carries the event left
    harness.send_and_process(&unsolicited_confirm(1));
    harness.expect_response(&overflow_response(2));
    harness.check_events(&[
        Event::UnsolicitedConfirmReceived(1),
        Event::BeginConfirm,
        Event::EndConfirm(class_1_binaries(1)),
        Event::EnterUnsolicitedConfirmWait(2),
    ]);
    harness.send_and_process(&unsolicited_confirm(2));
    harness.check_events(&[
        Event::UnsolicitedConfirmReceived(2),
        Event::BeginConfirm,
        Event::Cleared(3),
        Event::EndConfirm(empty_buffer_state()),
    ]);

    // Integrity poll response should not contain EVENT_BUFFER_OVERFLOW flag anymore
    harness.test_request_response(
        &[
            0xC0, 0x01, 60, 2, 0x06, 60, 3, 0x06, 60, 4, 0x06, 60, 1, 0x06,
        ],
        // binary input 0, false
        &with_objects(
            empty_response(0, 0),
            &[0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ),
    );
}

#[test]
fn malformed_request_during_unsolicited_confirm_wait_leaves_the_unsolicited_response() {
    let mut harness = new_harness(get_default_unsolicited_config());
    send_unsolicited_event(&mut harness);

    // read, seq == 1, g1v2 with a 1-byte start/stop qualifier but no start or stop
    harness.test_request_response(
        &[0xC1, 0x01, 0x01, 0x02, 0x00],
        &empty_response(1, iin2::PARAMETER_ERROR),
    );

    // the unsolicited response is retried unchanged
    harness.advance_to_next_deadline();
    harness.expect_response(&unsolicited_event());
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, true)]);

    // and its confirm is still accepted
    harness.send_and_process(&unsolicited_confirm(1));
    harness.check_events(&[
        Event::UnsolicitedConfirmReceived(1),
        Event::BeginConfirm,
        Event::Cleared(0),
        Event::EndConfirm(empty_buffer_state()),
    ]);
}

/// An unsolicited build that selects class 1 events but writes none of them, because the first
/// one can't fit in the unsolicited buffer, doesn't leave them selected for the next READ
#[test]
fn read_after_an_unsolicited_build_that_wrote_nothing_reports_only_what_it_selects() {
    let mut config = get_default_unsolicited_config();
    config.unsolicited_buffer_size = BufferSize::min();
    let mut harness = new_harness(config);
    harness.confirm_null_unsolicited();

    harness.transaction(|db| {
        db.add(0, Some(EventClass::Class1), OctetStringConfig::default());
        db.add(0, Some(EventClass::Class2), BinaryInputConfig::default());
        db.update(
            0,
            &OctetString::new(&[0xAA; 255]).unwrap(),
            UpdateOptions::default(),
        );
        db.update(
            0,
            &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
    });

    // enable class 1 only, after which the unsolicited build selects the octet string event
    harness.test_request_response(
        &[0xC0, 0x14, 60, 2, 0x06],
        &solicited(0, false, iin1::RESTART | iin1::CLASS_1 | iin1::CLASS_2, 0),
    );

    // a class 2 READ reports the binary event, and not the class 1 octet string
    harness.test_request_response(
        &[0xC1, 0x01, 60, 3, 0x06],
        &with_objects(
            solicited(1, true, iin1::RESTART | iin1::CLASS_1, 0),
            &g2v1_events(0..1),
        ),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);
}

/// A broadcast DISABLE_UNSOLICITED whose object header is cut short isn't processed, so it leaves
/// the unsolicited response's retries, at the time the response set
#[test]
fn broadcast_disable_unsolicited_with_bad_object_headers_leaves_the_retries() {
    let mut harness = new_harness(get_default_unsolicited_config());
    // the response with the event is sent at time zero
    send_unsolicited_event(&mut harness);

    // the class 1 object header is cut short
    harness.send_broadcast(BroadcastConfirmMode::NotRequired, &[0xC0, 0x15, 60, 2]);
    harness.check_events(&[Event::BroadcastReceived(
        FunctionCode::DisableUnsolicited,
        BroadcastAction::BadObjectHeaders,
    )]);

    harness.advance_to_next_deadline();
    harness.expect_response(&unsolicited_event());
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, true)]);
    assert_eq!(harness.elapsed(), CONFIRM_TIMEOUT);
}
