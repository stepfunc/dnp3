// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! READs that mix headers the outstation can answer with ones it can't, answered at once or
//! deferred, and headers whose qualifier the variation can't take

use crate::app::measurement::*;
use crate::outstation::database::*;
use crate::outstation::tests::harness::core_harness::new_harness;
use crate::outstation::tests::harness::*;
use crate::util::test_support::named_case;

/// READ of four headers, two of them unsupported:
/// g1v2 8-bit start/stop 0 to 1, g13v1 all objects, g2v0 8-bit count of 1, g111v1 8-bit count of 1
const READ_SUPPORTED_AND_UNSUPPORTED: &[u8] = &[
    0xC0, 0x01, 0x01, 0x02, 0x00, 0x00, 0x01, 0x0D, 0x01, 0x06, 0x02, 0x00, 0x07, 0x01, 0x6F, 0x01,
    0x07, 0x01,
];

/// the response to [`READ_SUPPORTED_AND_UNSUPPORTED`] with CON, the class 1 IIN for the event left
/// and OBJECT_UNKNOWN: the first binary input event, then both binary inputs in g1v2
fn supported_response() -> Vec<u8> {
    let objects = [
        g2v1_events(0..1),
        vec![0x01, 0x02, 0x01, 0x00, 0x00, 0x01, 0x00, 0x81, 0x81],
    ]
    .concat();
    with_objects(
        solicited(0, true, iin1::RESTART | iin1::CLASS_1, iin2::OBJECT_UNKNOWN),
        &objects,
    )
}

fn add_binary_inputs_with_events(db: &mut Database) {
    for index in [0, 1] {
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
}

#[test]
fn read_selects_its_supported_headers_and_reports_the_unsupported_ones() {
    let mut harness = new_harness(get_default_config());
    harness.transaction(add_binary_inputs_with_events);
    harness.test_request_response(READ_SUPPORTED_AND_UNSUPPORTED, &supported_response());
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
}

/// catches a deferred READ that keeps only the headers it could select, or forgets the IIN2.1 of
/// the others, by the time it's answered
#[test]
fn deferred_read_selects_its_supported_headers_and_reports_the_unsupported_ones() {
    let mut harness = new_harness(get_default_unsolicited_config());
    harness.confirm_null_unsolicited();
    harness.enable_unsolicited();
    harness.transaction(add_binary_inputs_with_events);
    harness.expect_response(&unsolicited(1, iin1::RESTART, &g2v1_events(0..2)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

    // deferred until the unsolicited confirm wait ends, here by its timeout
    harness.send_and_process(READ_SUPPORTED_AND_UNSUPPORTED);
    harness.expect_no_response();
    harness.advance_to_next_deadline();
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);
    harness.expect_response(&supported_response());
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
}

#[test]
fn read_of_a_variation_the_qualifier_cannot_carry_sets_parameter_error() {
    let mut harness = new_harness(get_default_config());
    harness.transaction(add_binary_inputs_with_events);

    let requests: [(&str, &[u8]); 6] = [
        (
            "g32v0, 8-bit start/stop, 0 to 1",
            &[0xC0, 0x01, 0x20, 0x00, 0x00, 0x00, 0x01],
        ),
        (
            "g2v1, 8-bit start/stop, 0 to 1",
            &[0xC0, 0x01, 0x02, 0x01, 0x00, 0x00, 0x01],
        ),
        (
            "g1v2, 8-bit count of 1",
            &[0xC0, 0x01, 0x01, 0x02, 0x07, 0x01],
        ),
        ("g50v1, all objects", &[0xC0, 0x01, 0x32, 0x01, 0x06]),
        (
            "g1v2, 8-bit start/stop, 1 to 0",
            &[0xC0, 0x01, 0x01, 0x02, 0x00, 0x01, 0x00],
        ),
        (
            "a supported header, then g2v1 with an 8-bit start/stop",
            &[
                0xC0, 0x01, 0x01, 0x02, 0x00, 0x00, 0x01, 0x02, 0x01, 0x00, 0x00, 0x01,
            ],
        ),
    ];

    for (case, request) in requests {
        named_case(case, || {
            harness.test_request_response(
                request,
                &solicited(
                    0,
                    false,
                    iin1::RESTART | iin1::CLASS_1,
                    iin2::PARAMETER_ERROR,
                ),
            );
        });
    }
}
