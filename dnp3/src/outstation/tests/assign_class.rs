// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! ASSIGN_CLASS through a session: the null response and its IIN, the callbacks that report an
//! accepted request, and the class of the events points generate afterwards, which the class IIN
//! bits of later responses show (buffered events report their class there until written)

use std::time::Duration;

use crate::app::measurement::*;
use crate::outstation::database::*;
use crate::outstation::tests::harness::core_harness::new_harness;
use crate::outstation::tests::harness::*;
use crate::outstation::{PointIndices, PointType};
use crate::util::test_support::named_case;

/// g60v2 (class 1)
const CLASS_1_HEADER: &[u8] = &[60, 2, 6];
/// g60v3 (class 2)
const CLASS_2_HEADER: &[u8] = &[60, 3, 6];
/// g60v1: no events
const NO_EVENTS_HEADER: &[u8] = &[60, 1, 6];
/// g1v0, all objects
const ALL_BINARY: &[u8] = &[1, 0, 6];

/// g1v0, 8-bit start/stop
fn binary_range(start: u8, stop: u8) -> Vec<u8> {
    vec![1, 0, 0, start, stop]
}

/// an ASSIGN_CLASS request with sequence number `seq` and these object headers
fn assign_class(seq: u8, headers: &[&[u8]]) -> Vec<u8> {
    [&[0xC0 | seq, 0x16][..], &headers.concat()].concat()
}

/// a READ of class 3, which has no events here, to see the class IIN bits
fn read_class_3(seq: u8) -> Vec<u8> {
    vec![0xC0 | seq, 0x01, 60, 4, 6]
}

/// the callbacks of a request that assigns every binary input to `class`
fn assigned_all_binary_inputs(class: Option<EventClass>) -> [Event; 3] {
    [
        Event::BeginAssignClass,
        Event::AssignClass(PointType::BinaryInput, PointIndices::All, class),
        Event::EndAssignClass,
    ]
}

/// `count` binary inputs in class 1
fn binary_inputs(count: u16) -> impl FnMut(&mut Database) {
    move |db| {
        for index in 0..count {
            db.add(
                index,
                Some(EventClass::Class1),
                BinaryInputConfig::default(),
            );
        }
    }
}

/// change binary input `index` to `value`, which generates an event in its class
fn change(index: u16, value: bool) -> impl FnMut(&mut Database) {
    move |db| {
        let value = BinaryInput::new(value, Flags::ONLINE, Time::synchronized(0));
        db.update(index, &value, UpdateOptions::detect_event());
    }
}

#[test]
fn an_accepted_request_is_reported_in_order() {
    let mut harness = new_harness(get_default_config());
    harness.transaction(binary_inputs(4));
    let request = assign_class(
        0,
        &[
            CLASS_2_HEADER,
            &binary_range(1, 2),
            NO_EVENTS_HEADER,
            ALL_BINARY,
        ],
    );
    harness.test_request_response(&request, &empty_response(0, 0));
    harness.check_events(&[
        Event::BeginAssignClass,
        Event::AssignClass(
            PointType::BinaryInput,
            PointIndices::Range(1, 2),
            Some(EventClass::Class2),
        ),
        Event::AssignClass(PointType::BinaryInput, PointIndices::All, None),
        Event::EndAssignClass,
    ]);
}

#[test]
fn buffered_events_keep_their_class_and_later_ones_take_the_new_one() {
    let mut harness = new_harness(get_default_config());
    harness.transaction(binary_inputs(1));
    harness.transaction(change(0, true));

    let request = assign_class(0, &[CLASS_2_HEADER, ALL_BINARY]);
    harness.test_request_response(
        &request,
        &solicited(0, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
    harness.check_events(&assigned_all_binary_inputs(Some(EventClass::Class2)));

    harness.transaction(change(0, false));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1 | iin1::CLASS_2, 0),
    );
}

#[test]
fn points_assigned_to_no_class_generate_no_events() {
    let mut harness = new_harness(get_default_config());
    harness.transaction(binary_inputs(1));
    let request = assign_class(0, &[NO_EVENTS_HEADER, ALL_BINARY]);
    harness.test_request_response(&request, &empty_response(0, 0));
    harness.check_events(&assigned_all_binary_inputs(None));

    harness.transaction(change(0, true));
    harness.test_request_response(&read_class_3(1), &empty_response(1, 0));
}

#[test]
fn a_rejected_request_changes_nothing_and_is_not_reported() {
    let mut harness = new_harness(get_default_config());
    harness.transaction(binary_inputs(4));
    // the first header is valid, but the range of the second isn't fully installed
    let request = assign_class(
        0,
        &[CLASS_2_HEADER, &binary_range(0, 1), &binary_range(2, 9)],
    );
    harness.test_request_response(&request, &empty_response(0, iin2::PARAMETER_ERROR));

    // binary input 0 is still in class 1
    harness.transaction(change(0, true));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
}

#[test]
fn request_errors_are_reported_with_iin2() {
    let mut harness = new_harness(get_default_config());
    harness.transaction(binary_inputs(1));
    let cases: [(&str, &[&[u8]], u8); 4] = [
        ("no object headers", &[], iin2::PARAMETER_ERROR),
        (
            "points before any class header: no class, which isn't supported",
            &[ALL_BINARY, CLASS_1_HEADER],
            iin2::PARAMETER_ERROR,
        ),
        (
            "a type without points",
            &[CLASS_1_HEADER, &[20, 0, 6]],
            iin2::OBJECT_UNKNOWN,
        ),
        (
            "an event group",
            &[CLASS_1_HEADER, &[2, 0, 6]],
            iin2::OBJECT_UNKNOWN,
        ),
    ];
    for (seq, (case, headers, iin2)) in (0u8..).zip(cases) {
        named_case(case, || {
            harness.test_request_response(&assign_class(seq, headers), &empty_response(seq, iin2));
        });
    }
}

#[test]
fn a_request_that_fails_to_parse_after_valid_headers_changes_nothing() {
    let mut harness = new_harness(get_default_config());
    harness.transaction(binary_inputs(1));
    // group 200 doesn't exist
    let request = assign_class(0, &[CLASS_2_HEADER, ALL_BINARY, &[200, 0, 6]]);
    harness.test_request_response(&request, &empty_response(0, iin2::OBJECT_UNKNOWN));

    harness.transaction(change(0, true));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
}

#[test]
fn an_application_without_support_answers_no_function_code_support() {
    let mut harness = new_harness(get_default_config());
    harness.transaction(binary_inputs(1));
    harness
        .application_data
        .lock()
        .unwrap()
        .support_assign_class = false;
    let request = assign_class(0, &[CLASS_2_HEADER, ALL_BINARY]);
    harness.test_request_response(&request, &empty_response(0, iin2::NO_FUNC_CODE_SUPPORT));

    // binary input 0 is still in class 1
    harness.transaction(change(0, true));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
}

#[test]
fn a_repeated_request_is_answered_again_without_being_applied_again() {
    let mut harness = new_harness(get_default_config());
    harness.transaction(binary_inputs(1));
    let request = assign_class(0, &[CLASS_2_HEADER, ALL_BINARY]);
    harness.test_request_response(&request, &empty_response(0, 0));
    harness.check_events(&assigned_all_binary_inputs(Some(EventClass::Class2)));

    // binary input 0 is added again in class 1, which a repeated request doesn't change
    harness.transaction(|db| {
        Remove::<BinaryInput>::remove(db, 0);
    });
    harness.transaction(binary_inputs(1));
    harness.test_request_response(&request, &empty_response(0, 0));

    harness.transaction(change(0, true));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
}

#[test]
fn assignments_are_charged_against_the_work_budget() {
    // 1000 points allow 8000 visits, and each all objects header costs 1001: 7 fit, 8 don't
    let mut harness = new_harness(get_default_config());
    harness.transaction(binary_inputs(1000));

    let seven = assign_class(0, &[CLASS_2_HEADER, &ALL_BINARY.repeat(7)]);
    harness.test_request_response(&seven, &empty_response(0, 0));
    assert_eq!(harness.drain_events().len(), 9);

    let eight = assign_class(1, &[CLASS_1_HEADER, &ALL_BINARY.repeat(8)]);
    harness.test_request_response(&eight, &empty_response(1, iin2::PARAMETER_ERROR));
}

#[test]
fn an_assignment_during_an_unsolicited_confirm_wait_leaves_that_response_alone() {
    let mut harness = new_harness(get_default_unsolicited_config());
    harness.confirm_null_unsolicited();
    // unsolicited responses for class 1 only
    harness.test_request_response(&[0xC0, 0x14, 60, 2, 6], &empty_response(0, 0));
    harness.transaction(add_binary_event);
    // binary input 0's class 1 event, waiting for its confirm
    let unsolicited = unsolicited(1, iin1::RESTART, &g2v1_events(0..1));
    harness.expect_response(&unsolicited);
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

    // answered right away, and the unconfirmed response is retried unchanged
    let request = assign_class(1, &[CLASS_2_HEADER, ALL_BINARY]);
    harness.test_request_response(&request, &empty_response(1, 0));
    harness.check_events(&assigned_all_binary_inputs(Some(EventClass::Class2)));
    harness.advance_to_next_deadline();
    harness.expect_response(&unsolicited);
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, true)]);
    harness.send_and_process(&unsolicited_confirm(1));
    harness.check_events(&[
        Event::UnsolicitedConfirmReceived(1),
        Event::BeginConfirm,
        Event::Cleared(0),
        Event::EndConfirm(empty_buffer_state()),
    ]);

    // the next event is in class 2, which unsolicited responses don't report
    harness.transaction(change(0, false));
    harness.expect_silence(Duration::from_secs(10));
    harness.test_request_response(
        &read_class_3(2),
        &solicited(2, false, iin1::RESTART | iin1::CLASS_2, 0),
    );
}
