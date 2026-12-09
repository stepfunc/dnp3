// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Octet strings share a header only with strings of the same length, which is the header's
//! variation: static values (g110) and events (g111)

use crate::app::measurement::OctetString;
use crate::outstation::database::{
    Add, Database, EventClass, OctetStringConfig, Update, UpdateOptions,
};
use crate::outstation::tests::harness::*;
use crate::util::test_support::named_case;

/// READ g110v0, every static octet string
const READ_STATIC: &[u8] = &[0xC0, 0x01, 110, 0, 0x06];

/// READ class 2
const READ_CLASS_2: &[u8] = &[0xC0, 0x01, 60, 3, 0x06];

/// octet strings at indices 0, 1, ..., in `class`, each updated to its value
fn add_strings(db: &mut Database, class: Option<EventClass>, values: &[&[u8]]) {
    for (index, value) in (0..).zip(values) {
        db.add(index, class, OctetStringConfig::default());
        db.update(
            index,
            &OctetString::new(value).unwrap(),
            UpdateOptions::default(),
        );
    }
}

/// three octet strings that were never updated, whose value is one zero byte
fn three_never_updated(db: &mut Database) {
    for index in 0..3 {
        db.add(index, None, OctetStringConfig::default());
    }
}

fn three_empty(db: &mut Database) {
    add_strings(db, None, &[&[], &[], &[]]);
}

fn lengths_one_two_and_three(db: &mut Database) {
    add_strings(db, None, &[&[0xAA], &[0xAA, 0xBB], &[0xAA, 0xBB, 0xCC]]);
}

/// what a test adds to the database
type Points = fn(&mut Database);

/// the values of two octet strings
type TwoValues = [&'static [u8]; 2];

#[test]
fn static_strings_share_a_header_only_with_strings_of_the_same_length() {
    // (case, the points, the response's objects)
    let cases: [(&str, Points, &[u8]); 3] = [
        (
            "the same length, in one g110v1 header",
            three_never_updated,
            &[110, 1, 0x01, 0, 0, 2, 0, 0x00, 0x00, 0x00],
        ),
        (
            "zero length, in one g110v0 header without values",
            three_empty,
            &[110, 0, 0x01, 0, 0, 2, 0],
        ),
        (
            "different lengths, in a header each",
            lengths_one_two_and_three,
            &[
                110, 1, 0x01, 0, 0, 0, 0, 0xAA, //
                110, 2, 0x01, 1, 0, 1, 0, 0xAA, 0xBB, //
                110, 3, 0x01, 2, 0, 2, 0, 0xAA, 0xBB, 0xCC,
            ],
        ),
    ];

    for (case, points, objects) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(points);

            harness
                .test_request_response(READ_STATIC, &with_objects(empty_response(0, 0), objects));
        });
    }
}

#[test]
fn events_share_a_header_only_with_events_of_the_same_length() {
    // (case, the values of class 2 strings 0 and 1, the response's objects)
    let cases: [(&str, TwoValues, &[u8]); 2] = [
        (
            "the same length, in one g111v1 header",
            [&[0xAA], &[0xBB]],
            &[111, 1, 0x28, 2, 0, 0, 0, 0xAA, 1, 0, 0xBB],
        ),
        (
            "different lengths, in a header each",
            [&[0xAA], &[0xAA, 0xBB]],
            &[
                111, 1, 0x28, 1, 0, 0, 0, 0xAA, //
                111, 2, 0x28, 1, 0, 1, 0, 0xAA, 0xBB,
            ],
        ),
    ];

    for (case, values, objects) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(|db| add_strings(db, Some(EventClass::Class2), &values));

            harness.test_request_response(
                READ_CLASS_2,
                &with_objects(solicited(0, true, iin1::RESTART, 0), objects),
            );
            harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
        });
    }
}
