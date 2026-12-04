// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! READs the outstation can't answer in full: OBJECT_UNKNOWN for objects it can't report,
//! PARAMETER_ERROR for indices that aren't installed, each alongside the data it can report, and
//! the event READs that select no events without an error

#![expect(
    clippy::arithmetic_side_effects,
    reason = "tests compute the expected number of values in a range"
)]

use crate::app::measurement::*;
use crate::app::BufferSize;
use crate::outstation::database::*;
use crate::outstation::tests::harness::core_harness::new_harness;
use crate::outstation::tests::harness::*;
use crate::util::test_support::named_case;

/// what a case adds to the database
type Points = fn(&mut Database);

/// a READ with sequence number 0 of `objects`
fn read(objects: &[u8]) -> Vec<u8> {
    with_objects([0xC0, 0x01], objects)
}

/// Each case adds its points, sends a READ of the objects, and expects the response, and the
/// solicited confirm wait if the response asks for a confirm
fn check_reads(cases: &[(&str, Points, &[u8], Vec<u8>)]) {
    for (case, points, objects, response) in cases {
        named_case(case, || {
            let mut harness = new_harness(get_default_config());
            harness.transaction(points);

            harness.test_request_response(&read(objects), response);
            if response[0] & 0x20 != 0 {
                harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
            }
        });
    }
}

fn no_points(_: &mut Database) {}

/// binary inputs at `indices`, each true, without events
fn binary_inputs(database: &mut Database, indices: &[u16]) {
    for &index in indices {
        database.add(
            index,
            Some(EventClass::Class1),
            BinaryInputConfig::default(),
        );
        database.update(
            index,
            &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::no_event(),
        );
    }
}

/// g1v2 of a true binary input at `index`, with flags ONLINE and a 2-byte start and stop
fn g1v2_true(index: u8) -> [u8; 8] {
    [0x01, 0x02, 0x01, index, 0x00, index, 0x00, 0x81]
}

/// a binary input event whose point is then removed
fn create_event_and_remove_point(database: &mut Database) {
    add_binary_event(database);
    assert!(Remove::<BinaryInput>::remove(database, 0));
}

/// the response with CON that carries the binary input event, with `iin1` and `iin2`
fn binary_event_response(iin1: u8, iin2: u8) -> Vec<u8> {
    with_objects(solicited(0, true, iin1, iin2), &g2v1_events(0..1))
}

/// A wrong implementation reports an object it can't report, answers it without the error, or
/// stops at the header it can't answer instead of answering the headers after it
#[test]
fn reads_of_objects_the_outstation_cannot_report_set_object_unknown() {
    let object_unknown = || empty_response(0, iin2::OBJECT_UNKNOWN).to_vec();
    check_reads(&[
        (
            "g1v0 all objects, without binary inputs",
            no_points,
            &[0x01, 0x00, 0x06],
            object_unknown(),
        ),
        (
            "g1v0 with a 1-byte range, without binary inputs",
            no_points,
            &[0x01, 0x00, 0x00, 0x00, 0x00],
            object_unknown(),
        ),
        (
            "g1v0 with a 2-byte range, without binary inputs",
            no_points,
            &[0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00],
            object_unknown(),
        ),
        (
            "g2v0, without binary inputs",
            no_points,
            &[0x02, 0x00, 0x06],
            object_unknown(),
        ),
        (
            "g4v0, without points",
            no_points,
            &[4, 0, 6],
            object_unknown(),
        ),
        (
            "g11v0, without points",
            no_points,
            &[11, 0, 6],
            object_unknown(),
        ),
        (
            "g22v0, without points",
            no_points,
            &[22, 0, 6],
            object_unknown(),
        ),
        (
            "g23v0, without points",
            no_points,
            &[23, 0, 6],
            object_unknown(),
        ),
        (
            "g32v0, without points",
            no_points,
            &[32, 0, 6],
            object_unknown(),
        ),
        (
            "g42v0, without points",
            no_points,
            &[42, 0, 6],
            object_unknown(),
        ),
        (
            "g111v0, without points",
            no_points,
            &[111, 0, 6],
            object_unknown(),
        ),
        (
            "g31v0, frozen analogs",
            no_points,
            &[31, 0, 6],
            object_unknown(),
        ),
        (
            "g33v0, frozen analog events",
            no_points,
            &[33, 0, 6],
            object_unknown(),
        ),
        (
            "g50v1 with a 1-byte count",
            no_points,
            &[0x32, 0x01, 0x07, 0x01],
            object_unknown(),
        ),
        (
            "g50v1 with a 2-byte count",
            no_points,
            &[0x32, 0x01, 0x08, 0x01, 0x00],
            object_unknown(),
        ),
        (
            "g13v0 all objects",
            no_points,
            &[13, 0, 0x06],
            object_unknown(),
        ),
        (
            "g13v0 with a 1-byte count",
            no_points,
            &[13, 0, 0x07, 0x01],
            object_unknown(),
        ),
        (
            "g13v0 with a 2-byte count",
            no_points,
            &[13, 0, 0x08, 0x01, 0x00],
            object_unknown(),
        ),
        (
            "g43v0 all objects",
            no_points,
            &[43, 0, 0x06],
            object_unknown(),
        ),
        (
            "g43v0 with a 1-byte count",
            no_points,
            &[43, 0, 0x07, 0x01],
            object_unknown(),
        ),
        (
            "g43v0 with a 2-byte count",
            no_points,
            &[43, 0, 0x08, 0x01, 0x00],
            object_unknown(),
        ),
        (
            "g50v1 with a count, then class 1 and class 2, which are answered",
            add_binary_event,
            &[0x32, 0x01, 0x07, 0x01, 0x3C, 0x02, 0x06, 0x3C, 0x03, 0x06],
            binary_event_response(iin1::RESTART, iin2::OBJECT_UNKNOWN),
        ),
    ]);
}

/// analog input 0 with the value 42, without events
fn analog_input_42(db: &mut Database) {
    db.add(0, Some(EventClass::Class1), AnalogInputConfig::default());
    db.update(
        0,
        &AnalogInput::new(42.0, Flags::ONLINE, Time::synchronized(0)),
        UpdateOptions::no_event(),
    );
}

/// A wrong implementation reports an index that isn't installed, drops the installed points around
/// it, or loses the error of one header when another has data
#[test]
fn reads_report_the_installed_points_with_parameter_error_for_the_others() {
    check_reads(&[
        (
            "g1v2 all objects of sparse indices, without an error",
            |db| binary_inputs(db, &[0, 2]),
            &[0x01, 0x02, 0x06],
            with_objects(empty_response(0, 0), &[g1v2_true(0), g1v2_true(2)].concat()),
        ),
        (
            "g1v2 with a 1-byte range from the last point past it, 4 to 5",
            |db| binary_inputs(db, &[0, 1, 2, 3, 4]),
            &[0x01, 0x02, 0x00, 0x04, 0x05],
            with_objects(empty_response(0, iin2::PARAMETER_ERROR), &g1v2_true(4)),
        ),
        (
            "g1v2 with a 1-byte range around a missing index, 0 to 2",
            |db| binary_inputs(db, &[0, 2]),
            &[0x01, 0x02, 0x00, 0x00, 0x02],
            with_objects(
                empty_response(0, iin2::PARAMETER_ERROR),
                &[g1v2_true(0), g1v2_true(2)].concat(),
            ),
        ),
        (
            "g1v0 with a 1-byte range of no installed index, 10 to 12",
            |db| binary_inputs(db, &[0, 1, 2, 3, 4]),
            &[0x01, 0x00, 0x00, 0x0A, 0x0C],
            empty_response(0, iin2::PARAMETER_ERROR).to_vec(),
        ),
        (
            "g30v1 all objects, g1v0 all objects without binary inputs, g30v1 5 to 5 not installed",
            analog_input_42,
            &[
                0x1E, 0x01, 0x06, 0x01, 0x00, 0x06, 0x1E, 0x01, 0x00, 0x05, 0x05,
            ],
            with_objects(
                empty_response(0, iin2::OBJECT_UNKNOWN | iin2::PARAMETER_ERROR),
                // g30v1 of analog input 0 with flags ONLINE and value 42, 2-byte start and stop
                &[
                    0x1E, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01, 0x2A, 0x00, 0x00, 0x00,
                ],
            ),
        ),
    ]);
}

/// An event READ that selects no events, or only events an earlier header of the READ already
/// selected, has no error: a wrong implementation sets OBJECT_UNKNOWN or PARAMETER_ERROR for it
#[test]
fn event_reads_that_select_no_more_events_have_no_error() {
    check_reads(&[
        (
            "class 0, 1, 2 and 3 without points",
            no_points,
            &[
                0x3C, 0x01, 0x06, 0x3C, 0x02, 0x06, 0x3C, 0x03, 0x06, 0x3C, 0x04, 0x06,
            ],
            empty_response(0, 0).to_vec(),
        ),
        (
            "g2v0 of binary inputs without an event class",
            |db| {
                db.add(0, None, BinaryInputConfig::default());
            },
            &[0x02, 0x00, 0x06],
            empty_response(0, 0).to_vec(),
        ),
        (
            "g2v0 after class 1, which selected the event",
            create_event_and_remove_point,
            &[0x3C, 0x02, 0x06, 0x02, 0x00, 0x06],
            binary_event_response(iin1::RESTART, 0),
        ),
        (
            "g2v0 twice",
            create_event_and_remove_point,
            &[0x02, 0x00, 0x06, 0x02, 0x00, 0x06],
            binary_event_response(iin1::RESTART, 0),
        ),
        (
            "g2v0 with a 1-byte count of 0, which leaves the class 1 event",
            create_event_and_remove_point,
            &[0x02, 0x00, 0x07, 0x00],
            solicited(0, false, iin1::RESTART | iin1::CLASS_1, 0).to_vec(),
        ),
    ]);
}

#[test]
fn events_of_a_removed_point_are_reported_until_confirmed() {
    let mut harness = new_harness(get_default_config());
    harness.transaction(create_event_and_remove_point);

    harness.test_request_response(
        &read(&[0x02, 0x00, 0x06]),
        &binary_event_response(iin1::RESTART, 0),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    // the confirm deletes the event
    harness.send_and_process(&confirm(0));
    harness.check_events(&[
        Event::SolicitedConfirmReceived(0),
        Event::BeginConfirm,
        Event::Cleared(0),
        Event::EndConfirm(empty_buffer_state()),
    ]);

    // no points and no events left
    harness.test_request_response(
        &[0xC1, 0x01, 0x02, 0x00, 0x06],
        &empty_response(1, iin2::OBJECT_UNKNOWN),
    );
}

#[test]
fn parameter_error_is_only_in_the_first_fragment_of_a_partial_range_read() {
    let mut config = get_default_config();
    config.solicited_buffer_size = BufferSize::min();
    let mut harness = new_harness(config);

    // 300 points, more g1v2 values than fit in one fragment
    harness.transaction(|db| {
        for index in 0..300 {
            db.add(
                index,
                Some(EventClass::Class1),
                BinaryInputConfig::default(),
            );
        }
    });

    // g1v2, 16-bit start/stop, 0 to 300
    harness.send_and_process(&read(&[0x01, 0x02, 0x01, 0x00, 0x00, 0x2C, 0x01]));

    // FIR and CON, with the error
    let first = harness.expect_write();
    assert_eq!(
        first[0..4],
        response_header(0xA0, iin1::RESTART, iin2::PARAMETER_ERROR)
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.send_and_process(&confirm(0));
    harness.check_events(&[
        Event::SolicitedConfirmReceived(0),
        Event::BeginConfirm,
        Event::EndConfirm(empty_buffer_state()),
    ]);

    // FIN, without the error
    let last = harness.expect_write();
    assert_eq!(last[0..4], response_header(0x41, iin1::RESTART, 0));

    // together, the fragments report exactly the installed points 0 to 299
    let (first_start, first_stop) = g1v2_restart_values(&first[4..]);
    let (last_start, last_stop) = g1v2_restart_values(&last[4..]);
    assert_eq!(first_start, 0);
    assert_eq!(last_start, first_stop + 1);
    assert_eq!(last_stop, 299);
}

/// the start and stop of the only g1v2 header in the objects, whose values all have just RESTART set
fn g1v2_restart_values(objects: &[u8]) -> (u16, u16) {
    assert_eq!(&objects[0..3], &[0x01, 0x02, 0x01]);
    let start = u16::from_le_bytes([objects[3], objects[4]]);
    let stop = u16::from_le_bytes([objects[5], objects[6]]);
    let values = &objects[7..];
    assert_eq!(values.len(), usize::from(stop - start) + 1);
    assert!(values.iter().all(|x| *x == 0x02));
    (start, stop)
}
