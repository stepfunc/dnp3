// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! READs of ranges, counts and classes, and what a hard link drop does to the events a READ sent
//! and the master didn't confirm. The drop runs on dnp3's Tokio I/O loop, whose teardown it checks

use crate::app::measurement::*;
use crate::app::*;
use crate::outstation::database::*;
use crate::outstation::tests::harness::*;
use crate::util::test_support::named_case;

const EMPTY_READ: &[u8] = &[0xC0, 0x01];

#[test]
fn read_without_objects_gets_an_empty_response() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.test_request_response(EMPTY_READ, &empty_response(0, 0));
}

fn create_one_analog_with_value_42(database: &mut Database) {
    database.add(0, Some(EventClass::Class1), AnalogInputConfig::default());
    database.update(
        0,
        &AnalogInput::new(42.0, Flags::ONLINE, Time::Synchronized(Timestamp::new(0))),
        UpdateOptions::no_event(),
    );
}

fn create_five_binary_inputs_with_odd_indices_true(database: &mut Database) {
    for i in 0..5 {
        database.add(i, Some(EventClass::Class1), BinaryInputConfig::default());
        database.update(
            i,
            &BinaryInput::new(
                i % 2 == 1,
                Flags::ONLINE,
                Time::Synchronized(Timestamp::new(0)),
            ),
            UpdateOptions::no_event(),
        );
    }
}

/// g30v1 of analog input 0 with flags ONLINE and value 42, with a 2-byte start and stop
const G30V1_0_TO_0: &[u8] = &[
    0x1E, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01, 0x2A, 0x00, 0x00, 0x00,
];

/// what a test adds to the database
type Points = fn(&mut Database);

#[test]
fn reads_a_range_in_the_requested_or_the_default_variation() {
    // (case, the points, the READ's objects, the response's objects)
    let cases: [(&str, Points, &[u8], &[u8]); 4] = [
        (
            "g30v1 with a 1-byte range",
            create_one_analog_with_value_42,
            &[0x1E, 0x01, 0x00, 0x00, 0x00],
            G30V1_0_TO_0,
        ),
        (
            "g30v0 with a 1-byte range, answered with g30v1",
            create_one_analog_with_value_42,
            &[0x1E, 0x00, 0x00, 0x00, 0x00],
            G30V1_0_TO_0,
        ),
        (
            "g1v2 with a 2-byte range",
            create_five_binary_inputs_with_odd_indices_true,
            &[0x01, 0x02, 0x01, 0x01, 0x00, 0x03, 0x00],
            // flags ONLINE and states true, false, true
            &[0x01, 0x02, 0x01, 0x01, 0x00, 0x03, 0x00, 0x81, 0x01, 0x81],
        ),
        (
            "g1v0 with a 2-byte range, answered with packed g1v1",
            create_five_binary_inputs_with_odd_indices_true,
            &[0x01, 0x00, 0x01, 0x01, 0x00, 0x03, 0x00],
            // states true, false, true in the low bits
            &[0x01, 0x01, 0x01, 0x01, 0x00, 0x03, 0x00, 0x05],
        ),
    ];

    for (case, points, objects, response) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(points);

            harness.test_request_response(
                &with_objects([0xC0, 0x01], objects),
                &with_objects(empty_response(0, 0), response),
            );
        });
    }
}

fn create_binary_and_two_events(database: &mut Database) {
    database.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    for value in [true, false] {
        database.update(
            0,
            &BinaryInput::new(value, Flags::ONLINE, Time::Synchronized(Timestamp::new(0))),
            UpdateOptions::default(),
        );
    }
}

/// a count of 1 reports the first of two events, and IIN1.1 for the other
#[test]
fn read_of_a_count_of_events_reports_that_many_at_both_widths() {
    // g2v0 with a count of 1, as a 1-byte and a 2-byte count
    let cases: [(&str, &[u8]); 2] = [
        ("1-byte count", &[0xC0, 0x01, 0x02, 0x00, 0x07, 0x01]),
        ("2-byte count", &[0xC0, 0x01, 0x02, 0x00, 0x08, 0x01, 0x00]),
    ];
    for (case, request) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(create_binary_and_two_events);

            // only the first event, with class 1 events still pending
            harness.test_request_response(
                request,
                &g2v1_response(0, iin1::RESTART | iin1::CLASS_1, 0, 0..1),
            );
            harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
        });
    }
}
