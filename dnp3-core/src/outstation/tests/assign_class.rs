// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! ASSIGN_CLASS through a session: the null response and its IIN, the callbacks that report an
//! accepted request, and the class of the events points generate afterwards, which the class IIN
//! bits of later responses show (buffered events report their class there until written)

use core::time::Duration;

use crate::app::measurement::*;
use crate::app::FunctionCode;
use crate::outstation::database::*;
use crate::outstation::tests::harness::header::ALL_BINARY;
use crate::outstation::tests::harness::*;
use crate::outstation::{PointIndices, PointType};
use crate::util::test_support::named_case;

/// g1v0, 8-bit start/stop
fn binary_range(start: u8, stop: u8) -> Vec<u8> {
    vec![1, 0, 0, start, stop]
}

/// g1v0, a one-byte index list of `indices`
fn binary_list(indices: &[u8]) -> Vec<u8> {
    let count = u8::try_from(indices.len()).unwrap();
    [&[1, 0, 0x17, count], indices].concat()
}

/// an ASSIGN_CLASS request with sequence number `seq` and these object headers
fn assign_class(seq: u8, headers: &[&[u8]]) -> Vec<u8> {
    app_request(FunctionCode::AssignClass, seq, headers)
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

#[test]
fn an_accepted_request_is_reported_in_order() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(binary_inputs(4));
    let request = assign_class(
        0,
        &[
            header::CLASS_2,
            &binary_range(1, 2),
            header::CLASS_0,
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
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(binary_inputs(1));
    harness.transaction(|db| set_binary(db, 0, true));

    let request = assign_class(0, &[header::CLASS_2, ALL_BINARY]);
    harness.test_request_response(
        &request,
        &solicited(0, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
    harness.check_events(&assigned_all_binary_inputs(Some(EventClass::Class2)));

    harness.transaction(|db| set_binary(db, 0, false));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1 | iin1::CLASS_2, 0),
    );
}

/// A point in no class still detects changes, so assigned a class later it reports only a change
/// from its last value: catches detecting events against a value recorded only for points with a
/// class
#[test]
fn points_assigned_to_no_class_generate_no_events() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(binary_inputs(1));
    let request = assign_class(0, &[header::CLASS_0, ALL_BINARY]);
    harness.test_request_response(&request, &empty_response(0, 0));
    harness.check_events(&assigned_all_binary_inputs(None));

    harness.transaction(|db| set_binary(db, 0, true));
    harness.test_request_response(&read_class_3(1), &empty_response(1, 0));

    let request = assign_class(2, &[header::CLASS_1, ALL_BINARY]);
    harness.test_request_response(&request, &empty_response(2, 0));
    harness.check_events(&assigned_all_binary_inputs(Some(EventClass::Class1)));
    harness.transaction(|db| set_binary(db, 0, true));
    harness.test_request_response(&read_class_3(3), &empty_response(3, 0));
}

/// a point type's group in ASSIGN_CLASS, how to add its point 0 in class 1, and how to change it
type PointCase = (u8, PointType, fn(&mut Database), fn(&mut Database));

/// every point type ASSIGN_CLASS accepts except binary inputs, which the other tests use
const OTHER_POINT_TYPES: [PointCase; 7] = [
    (
        3,
        PointType::DoubleBitBinaryInput,
        |db| {
            db.add(
                0,
                Some(EventClass::Class1),
                DoubleBitBinaryInputConfig::default(),
            );
        },
        |db| {
            let value = DoubleBitBinaryInput::new(
                DoubleBit::DeterminedOn,
                Flags::ONLINE,
                Time::synchronized(0),
            );
            db.update(0, &value, UpdateOptions::default());
        },
    ),
    (
        10,
        PointType::BinaryOutputStatus,
        |db| {
            db.add(
                0,
                Some(EventClass::Class1),
                BinaryOutputStatusConfig::default(),
            );
        },
        |db| {
            let value = BinaryOutputStatus::new(true, Flags::ONLINE, Time::synchronized(0));
            db.update(0, &value, UpdateOptions::default());
        },
    ),
    (
        20,
        PointType::Counter,
        |db| {
            db.add(0, Some(EventClass::Class1), CounterConfig::default());
        },
        |db| {
            db.update(
                0,
                &Counter::new(1, Flags::ONLINE, Time::synchronized(0)),
                UpdateOptions::default(),
            );
        },
    ),
    (
        21,
        PointType::FrozenCounter,
        |db| {
            db.add(0, Some(EventClass::Class1), FrozenCounterConfig::default());
        },
        |db| {
            let value = FrozenCounter::new(1, Flags::ONLINE, Time::synchronized(0));
            db.update(0, &value, UpdateOptions::default());
        },
    ),
    (
        30,
        PointType::AnalogInput,
        |db| {
            db.add(0, Some(EventClass::Class1), AnalogInputConfig::default());
        },
        |db| {
            let value = AnalogInput::new(1.0, Flags::ONLINE, Time::synchronized(0));
            db.update(0, &value, UpdateOptions::default());
        },
    ),
    (
        40,
        PointType::AnalogOutputStatus,
        |db| {
            db.add(
                0,
                Some(EventClass::Class1),
                AnalogOutputStatusConfig::default(),
            );
        },
        |db| {
            let value = AnalogOutputStatus::new(1.0, Flags::ONLINE, Time::synchronized(0));
            db.update(0, &value, UpdateOptions::default());
        },
    ),
    (
        110,
        PointType::OctetString,
        |db| {
            db.add(0, Some(EventClass::Class1), OctetStringConfig::default());
        },
        |db| {
            let value = OctetString::new(&[1]).unwrap();
            db.update(0, &value, UpdateOptions::default());
        },
    ),
];

/// Each point type's assignment applies to that type's points: with only that type installed, an
/// assignment checked against another type's points fails, and one applied to another type's
/// points leaves the event in class 1. Catches a crossed or copy-pasted arm in the dispatch by
/// point type
#[test]
fn each_point_type_is_assigned_in_its_own_points() {
    for (group, point_type, add, change) in OTHER_POINT_TYPES {
        named_case(group, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(add);

            let request = assign_class(0, &[header::CLASS_2, &[group, 0, 6]]);
            harness.test_request_response(&request, &empty_response(0, 0));
            harness.check_events(&[
                Event::BeginAssignClass,
                Event::AssignClass(point_type, PointIndices::All, Some(EventClass::Class2)),
                Event::EndAssignClass,
            ]);

            harness.transaction(change);
            harness.test_request_response(
                &read_class_3(1),
                &solicited(1, false, iin1::RESTART | iin1::CLASS_2, 0),
            );
        });
    }
}

/// Output command headers in a set are accepted and assign nothing, since the outstation reports
/// no output command events: the request gets a null response and reports only its point header,
/// whose events then come in the set's class. Catches a command header refused, reported as an
/// assignment, or ending the set before the point header after it
#[test]
fn output_commands_in_a_set_are_accepted_and_assign_nothing() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(binary_inputs(1));
    // class 2, g12v0 all objects, g41v0 two-byte range 0 to 3, all binary inputs
    let request = assign_class(
        0,
        &[
            header::CLASS_2,
            &[12, 0, 0x06],
            &[41, 0, 0x01, 0, 0, 3, 0],
            ALL_BINARY,
        ],
    );
    harness.test_request_response(&request, &empty_response(0, 0));
    harness.check_events(&assigned_all_binary_inputs(Some(EventClass::Class2)));

    harness.transaction(|db| set_binary(db, 0, true));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_2, 0),
    );
}

/// A request that names only output commands is accepted with a null response, reported by its
/// begin and end alone, and leaves the output status points in their class. Run once with only
/// binary output status installed and once with only analog output status, so each command group
/// is checked against its own status type. Catches a command header applied to the output status
/// points of its type
#[test]
fn a_request_of_only_output_commands_changes_no_class() {
    let status_types = OTHER_POINT_TYPES.into_iter().filter(|(_, point_type, ..)| {
        matches!(
            point_type,
            PointType::BinaryOutputStatus | PointType::AnalogOutputStatus
        )
    });
    for (group, _, add, change) in status_types {
        named_case(group, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(add);

            // no class, g41v0 all objects, g12v0 one-byte range 0 to 3
            let request = assign_class(0, &[header::CLASS_0, &[41, 0, 0x06], &[12, 0, 0x00, 0, 3]]);
            harness.test_request_response(&request, &empty_response(0, 0));
            harness.check_events(&[Event::BeginAssignClass, Event::EndAssignClass]);

            // the point's event is still in class 1
            harness.transaction(change);
            harness.test_request_response(
                &read_class_3(1),
                &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
            );
        });
    }
}

/// An ASSIGN_CLASS of a range of octet strings, named by g110v0, with the default parse options.
/// Catches the range refused without the option to parse zero-length strings, or applied to other
/// indices
#[test]
fn a_range_of_octet_strings_is_assigned_with_the_default_parse_options() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        for index in 0..4 {
            db.add(
                index,
                Some(EventClass::Class1),
                OctetStringConfig::default(),
            );
        }
    });

    // g110v0, 8-bit start/stop, 1 to 2
    let request = assign_class(0, &[header::CLASS_2, &[110, 0, 0, 1, 2]]);
    harness.test_request_response(&request, &empty_response(0, 0));
    harness.check_events(&[
        Event::BeginAssignClass,
        Event::AssignClass(
            PointType::OctetString,
            PointIndices::Range(1, 2),
            Some(EventClass::Class2),
        ),
        Event::EndAssignClass,
    ]);
}

/// An index list assigns exactly its points, reported one call per index in its order, repeated
/// ones included: the points it names report their events in the new class and the others keep
/// theirs, and a later list to no class turns off the events of a point an earlier list named.
/// Catches the list applied to a range spanning its indices, reported once or deduplicated,
/// refused, or skipped when it assigns no class
#[test]
fn an_index_list_assigns_exactly_its_points() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(binary_inputs(4));
    let request = assign_class(
        0,
        &[
            header::CLASS_2,
            &binary_list(&[3, 1, 3, 0]),
            header::CLASS_0,
            &binary_list(&[0, 0]),
        ],
    );
    harness.test_request_response(&request, &empty_response(0, 0));
    let assigned = |index, class| {
        Event::AssignClass(
            PointType::BinaryInput,
            PointIndices::Range(index, index),
            class,
        )
    };
    let class_2 = |index| assigned(index, Some(EventClass::Class2));
    harness.check_events(&[
        Event::BeginAssignClass,
        class_2(3),
        class_2(1),
        class_2(3),
        class_2(0),
        assigned(0, None),
        assigned(0, None),
        Event::EndAssignClass,
    ]);

    harness.transaction(|db| {
        for index in 0..4 {
            set_binary(db, index, true);
        }
    });
    let read_class_2 = app_request(FunctionCode::Read, 1, &[header::CLASS_2]);
    harness.test_request_response(
        &read_class_2,
        &with_objects(
            solicited(1, true, iin1::RESTART | iin1::CLASS_1, 0),
            &g2v1_of(&[(1, true), (3, true)]),
        ),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);
}

/// An index list with an index that has no point rejects the request: nothing changes and
/// nothing is reported. Catches the installed indices assigned anyway, or the missing one ignored
#[test]
fn an_index_list_with_a_missing_point_changes_nothing() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(binary_inputs(4));
    let request = assign_class(0, &[header::CLASS_2, &binary_list(&[0, 9])]);
    harness.test_request_response(&request, &empty_response(0, iin2::PARAMETER_ERROR));
    harness.check_no_events();

    // binary input 0 is still in class 1
    harness.transaction(|db| set_binary(db, 0, true));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
}

#[test]
fn a_rejected_request_changes_nothing_and_is_not_reported() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(binary_inputs(4));
    // the first header is valid, but the range of the second isn't fully installed
    let request = assign_class(
        0,
        &[header::CLASS_2, &binary_range(0, 1), &binary_range(2, 9)],
    );
    harness.test_request_response(&request, &empty_response(0, iin2::PARAMETER_ERROR));

    // binary input 0 is still in class 1
    harness.transaction(|db| set_binary(db, 0, true));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
}

#[test]
fn request_errors_are_reported_with_iin2() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(binary_inputs(1));
    let cases: [(&str, &[&[u8]], u8); 5] = [
        ("no object headers", &[], iin2::PARAMETER_ERROR),
        (
            "points before any class header: no class, which isn't supported",
            &[ALL_BINARY, header::CLASS_1],
            iin2::PARAMETER_ERROR,
        ),
        (
            "a type without points",
            &[header::CLASS_1, &[20, 0, 6]],
            iin2::OBJECT_UNKNOWN,
        ),
        (
            "an index list of a type without points",
            &[header::CLASS_1, &[20, 0, 0x17, 1, 0]],
            iin2::OBJECT_UNKNOWN,
        ),
        (
            "an event group",
            &[header::CLASS_1, &[2, 0, 6]],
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
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(binary_inputs(1));
    // group 200 doesn't exist
    let request = assign_class(0, &[header::CLASS_2, ALL_BINARY, &[200, 0, 6]]);
    harness.test_request_response(&request, &empty_response(0, iin2::OBJECT_UNKNOWN));

    harness.transaction(|db| set_binary(db, 0, true));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
}

#[test]
fn an_application_without_support_answers_no_function_code_support() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(binary_inputs(1));
    harness
        .application_data
        .lock()
        .unwrap()
        .support_assign_class = false;
    let request = assign_class(0, &[header::CLASS_2, ALL_BINARY]);
    harness.test_request_response(&request, &empty_response(0, iin2::NO_FUNC_CODE_SUPPORT));

    // binary input 0 is still in class 1
    harness.transaction(|db| set_binary(db, 0, true));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
}

#[test]
fn a_repeated_request_is_answered_again_without_being_applied_again() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(binary_inputs(1));
    let request = assign_class(0, &[header::CLASS_2, ALL_BINARY]);
    harness.test_request_response(&request, &empty_response(0, 0));
    harness.check_events(&assigned_all_binary_inputs(Some(EventClass::Class2)));

    // binary input 0 is added again in class 1, which a repeated request doesn't change
    harness.transaction(|db| {
        Remove::<BinaryInput>::remove(db, 0);
    });
    harness.transaction(binary_inputs(1));
    harness.test_request_response(&request, &empty_response(0, 0));

    harness.transaction(|db| set_binary(db, 0, true));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
}

#[test]
fn assignments_are_admitted_against_the_work_budget() {
    // 1000 points allow 8000 records, and each all objects header names the 1000: 8 fit, 9 don't
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(binary_inputs(1000));

    let eight = assign_class(0, &[header::CLASS_2, &ALL_BINARY.repeat(8)]);
    harness.test_request_response(&eight, &empty_response(0, 0));
    assert_eq!(harness.drain_events().len(), 10);

    let nine = assign_class(1, &[header::CLASS_1, &ALL_BINARY.repeat(9)]);
    harness.test_request_response(&nine, &empty_response(1, iin2::PARAMETER_ERROR));
    harness.check_no_events();
}

/// Output command headers name no records, so they cost nothing against the work budget: nine
/// headers of a command group, with 1000 points of its output status type installed, are
/// accepted where nine all-objects headers of the points aren't. Catches a command header
/// priced as the output status points of its type
#[test]
fn output_commands_are_not_charged_against_the_work_budget() {
    // a command group, and how to install 1000 points of its output status type
    type Case = (u8, fn(&mut Database));
    let cases: [Case; 2] = [
        (12, |db| {
            for index in 0..1000 {
                db.add(
                    index,
                    Some(EventClass::Class1),
                    BinaryOutputStatusConfig::default(),
                );
            }
        }),
        (41, |db| {
            for index in 0..1000 {
                db.add(
                    index,
                    Some(EventClass::Class1),
                    AnalogOutputStatusConfig::default(),
                );
            }
        }),
    ];
    for (group, add) in cases {
        named_case(group, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(add);

            let nine = assign_class(0, &[header::CLASS_2, &[group, 0, 0x06].repeat(9)]);
            harness.test_request_response(&nine, &empty_response(0, 0));
            harness.check_events(&[Event::BeginAssignClass, Event::EndAssignClass]);
        });
    }
}

#[test]
fn an_assignment_during_an_unsolicited_confirm_wait_leaves_that_response_alone() {
    let mut outstation = TestOutstation::new(get_default_unsolicited_config());
    let mut harness = outstation.begin();
    harness.confirm_null_unsolicited();
    // unsolicited responses for class 1 only
    harness.test_request_response(
        &enable_unsolicited(0, [true, false, false]),
        &empty_response(0, 0),
    );
    // binary input 0's class 1 event, waiting for its confirm
    let unsolicited = harness.send_unsolicited_event();

    // answered right away, and the unconfirmed response is retried unchanged
    let request = assign_class(1, &[header::CLASS_2, ALL_BINARY]);
    harness.test_request_response(&request, &empty_response(1, 0));
    harness.check_events(&assigned_all_binary_inputs(Some(EventClass::Class2)));
    harness.advance_to_next_deadline();
    harness.expect_response(&unsolicited);
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, true)]);
    harness.confirm_unsolicited(1, 0..1, empty_buffer_state());

    // the next event is in class 2, which unsolicited responses don't report
    harness.transaction(|db| set_binary(db, 0, false));
    harness.expect_silence_for(Duration::from_secs(10));
    harness.test_request_response(
        &read_class_3(2),
        &solicited(2, false, iin1::RESTART | iin1::CLASS_2, 0),
    );
}
