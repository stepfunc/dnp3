// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The IIN bits of requests the outstation can't or won't process, the bits the application sets,
//! and an event buffer overflow that a confirm or a discard makes room after

use crate::app::measurement::{Counter, Flags, Time};
use crate::app::parse::header_identity_tests::DATALESS_COUNT_VARIATIONS;
use crate::app::{EventClasses, Timestamp};
use crate::outstation::database::*;
use crate::outstation::tests::harness::*;
use crate::outstation::{ApplicationIin, RequestError};
use crate::util::test_support::named_case;

/// WRITE of g50v1, the absolute time
const WRITE_ABSOLUTE_TIME: &[u8] = &[
    0xC0, 0x02, 50, 1, 0x07, 1, 0xC0, 0x24, 0x0E, 0xDA, 0x77, 0x01,
];

/// AUTHENTICATE_FILE with a g70v2 whose user name of 2 bytes starts at `offset`; only 12 parses
fn authenticate_file(offset: u8) -> Vec<u8> {
    vec![
        0x1D, 70, 2, 0x5B, 1, 16, 0, offset, 0, 2, 0, 14, 0, 2, 0, 0xFE, 0xCA, 0xAD, 0xDE, b'a',
        b'b', b'c', b'd',
    ]
}

/// Answer each request (a function code and objects, `case`) on its own outstation with an
/// otherwise empty response that sets `iin2`, without a callback
fn expect_answers_with(iin2: u8, cases: &[(&str, &[u8])]) {
    for (case, request) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.test_request_response(&with_objects([0xC0], request), &empty_response(0, iin2));
        });
    }
}

#[test]
fn functions_that_are_not_supported_set_no_func_code_support() {
    let authenticate_file = authenticate_file(12);
    expect_answers_with(
        iin2::NO_FUNC_CODE_SUPPORT,
        &[
            ("function code 0x70, which doesn't exist", &[0x70]),
            ("SAVE_CONFIG", &[0x13]),
            ("AUTHENTICATE_FILE whose g70v2 parses", &authenticate_file),
        ],
    );
}

#[test]
fn objects_that_cannot_be_read_or_written_set_object_unknown() {
    expect_answers_with(
        iin2::OBJECT_UNKNOWN,
        &[
            ("READ of g200v0, which doesn't exist", &[0x01, 200, 0x00]),
            ("READ of g13v1, which can't be read", &[0x01, 13, 1, 0x06]),
            (
                "READ of g70v5 with a free-format qualifier",
                &[0x01, 70, 5, 0x5B, 1, 8, 0, 1, 2, 3, 4, 5, 6, 7, 8],
            ),
            (
                "WRITE of g1v2, which can't be written",
                &[0x02, 1, 2, 0x00, 0, 0, 0x01],
            ),
            ("WRITE of g34v0", &[0x02, 34, 0, 0x00, 0, 1]),
        ],
    );
}

#[test]
fn requests_whose_objects_do_not_parse_or_take_another_qualifier_set_parameter_error() {
    let authenticate_file = authenticate_file(13);
    expect_answers_with(
        iin2::PARAMETER_ERROR,
        &[
            (
                "READ of g2v1 with a 1-byte count and index",
                &[0x01, 2, 1, 0x17, 1, 0, 0x01],
            ),
            (
                "READ of g2v1 with a 2-byte count and index",
                &[0x01, 2, 1, 0x28, 1, 0, 0, 0, 0x01],
            ),
            (
                "READ of g1v2 with the unsupported qualifier 0x02",
                &[0x01, 1, 2, 0x02],
            ),
            (
                "READ of g1v2 with the invalid qualifier 0xFF",
                &[0x01, 1, 2, 0xFF],
            ),
            ("READ of g1v2 from 5 to 4", &[0x01, 1, 2, 0x00, 5, 4]),
            (
                "READ of g70v5 with a free-format count of 2",
                &[0x01, 70, 5, 0x5B, 2],
            ),
            ("WRITE of g0v240 with all objects", &[0x02, 0, 240, 0x06]),
            (
                "WRITE of g0v240 with an unsigned integer of 3 bytes",
                &[0x02, 0, 240, 0x00, 0, 0, 2, 3, 1, 2, 3],
            ),
            ("WRITE of g34v1 with all objects", &[0x02, 34, 1, 0x06]),
            (
                "WRITE of g110v0, an octet string of zero length",
                &[0x02, 110, 0, 0x00, 0, 0],
            ),
            (
                // the 6 bytes of object data also read as a g80v1 header that clears the restart
                // IIN
                "WRITE of a count of 2 g32v2, which are events",
                &[0x02, 32, 2, 0x07, 2, 80, 1, 0x00, 7, 7, 0x00],
            ),
            (
                "WRITE of a 1-byte count of g32v1 without data",
                &[0x02, 32, 1, 0x07, 1],
            ),
            (
                "WRITE of a 2-byte count of g32v1 without data",
                &[0x02, 32, 1, 0x08, 1, 0],
            ),
            (
                "AUTHENTICATE_FILE whose g70v2 user name starts at offset 13, not 12",
                &authenticate_file,
            ),
        ],
    );
}

#[test]
fn non_read_with_a_count_of_objects_that_carry_no_data_is_malformed() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    let mut seq: u8 = 0;
    for function in [0x02, 0x05] {
        for variation in DATALESS_COUNT_VARIATIONS {
            let (group, var) = variation.to_group_and_var();
            let counts: [&[u8]; 2] = [&[0x07, 1], &[0x08, 1, 0]];
            for count in counts {
                // followed by a g80v1 header that would clear the restart IIN
                let request = [
                    &[0xC0 | seq, function, group, var],
                    count,
                    &[80, 1, 0x00, 7, 7, 0x00],
                ]
                .concat();
                harness
                    .test_request_response(&request, &empty_response(seq, iin2::PARAMETER_ERROR));
                seq = seq.wrapping_add(1) & 0x0F;
            }
        }
    }
}

#[test]
fn object_headers_in_a_request_that_takes_none_set_parameter_error() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    let no_function_and_parameter = iin2::NO_FUNC_CODE_SUPPORT | iin2::PARAMETER_ERROR;

    // COLD_RESTART and SAVE_CONFIG take no objects
    harness.test_request_response(
        &[0xC0, 0x0D, 60, 1, 0x06],
        &empty_response(0, no_function_and_parameter),
    );
    harness.check_events(&[Event::ColdRestart(None)]);
    harness.test_request_response(
        &[0xC1, 0x13, 60, 1, 0x06],
        &empty_response(1, no_function_and_parameter),
    );

    // ASSIGN_CLASS takes objects: a class header alone is an empty assignment set
    harness.test_request_response(&[0xC2, 0x16, 60, 1, 0x06], &empty_response(2, 0));
    harness.check_events(&[Event::BeginAssignClass, Event::EndAssignClass]);
}

#[test]
fn write_accepts_two_byte_qualifiers() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    // clear the restart IIN with a 2-byte start/stop
    harness.test_request_response(
        &[0xC0, 0x02, 80, 1, 0x01, 7, 0, 7, 0, 0x00],
        &solicited(0, false, 0, 0),
    );

    // write the time with a 2-byte count
    harness.test_request_response(
        &[
            0xC1, 0x02, 50, 1, 0x08, 1, 0, 0xC0, 0x24, 0x0E, 0xDA, 0x77, 0x01,
        ],
        &solicited(1, false, 0, 0),
    );

    harness.check_events(&[
        Event::ClearRestartIIN,
        Event::WriteAbsoluteTime(Timestamp::new(1614271096000)),
    ]);
}

#[test]
fn write_keeps_the_error_of_an_earlier_header() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    // an unsupported g1v2 header followed by clearing the restart IIN, which still clears it
    harness.test_request_response(
        &[0xC0, 0x02, 1, 2, 0x00, 0, 0, 0x01, 80, 1, 0x00, 7, 7, 0x00],
        &solicited(0, false, 0, iin2::OBJECT_UNKNOWN),
    );
    harness.check_events(&[Event::ClearRestartIIN]);
}

#[test]
fn the_application_s_request_errors_set_object_unknown_or_parameter_error() {
    use RequestError::*;

    // (case, the error the application returns, the request, the IIN2 of the response)
    let cases: [(&str, RequestError, &[u8], u8); 5] = [
        (
            "time WRITE not supported",
            NotSupported,
            WRITE_ABSOLUTE_TIME,
            iin2::OBJECT_UNKNOWN,
        ),
        (
            "dead band WRITE declined",
            NotSupported,
            &[0xC0, 0x02, 34, 1, 0x17, 1, 0, 0xCA, 0xFE],
            iin2::OBJECT_UNKNOWN,
        ),
        (
            "IMMEDIATE_FREEZE not supported",
            NotSupported,
            &[0xC0, 0x07, 20, 0, 0x06],
            iin2::OBJECT_UNKNOWN,
        ),
        (
            "time WRITE with a parameter error",
            ParameterError,
            WRITE_ABSOLUTE_TIME,
            iin2::PARAMETER_ERROR,
        ),
        (
            "IMMEDIATE_FREEZE with a parameter error",
            ParameterError,
            &[0xC0, 0x07, 20, 0, 0x06],
            iin2::PARAMETER_ERROR,
        ),
    ];

    for (case, error, request, iin2) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.application_data.lock().unwrap().request_error = Some(error);

            harness.test_request_response(request, &empty_response(0, iin2));
        });
    }
}

// catches an outstation that parses zero-length strings as a process-wide setting, or another
// session's config, says instead of as its own config does
#[test]
fn an_outstation_parses_zero_length_strings_only_if_its_config_says_to() {
    // WRITE g110v0 (an octet string of zero length) with a start/stop of 0 to 0
    let write = [0xC0, 0x02, 110, 0, 0x00, 0, 0];
    // both exist before either is asked, so neither can see a setting the other overwrote
    let mut parser = TestOutstation::new(get_default_config().parse_zero_length_strings(true));
    let mut rejecter = TestOutstation::new(get_default_config());
    let mut parsing = parser.begin();
    let mut rejecting = rejecter.begin();
    parsing.test_request_response(&write, &empty_response(0, iin2::OBJECT_UNKNOWN));
    rejecting.test_request_response(&write, &empty_response(0, iin2::PARAMETER_ERROR));
}

/// each application IIN flag set alone, with the bits it sets in IIN1 and IIN2
fn application_iin_flags() -> [(&'static str, ApplicationIin, u8, u8); 4] {
    let none = ApplicationIin::default();
    [
        (
            "need time",
            ApplicationIin {
                need_time: true,
                ..none
            },
            iin1::NEED_TIME,
            0,
        ),
        (
            "local control",
            ApplicationIin {
                local_control: true,
                ..none
            },
            iin1::LOCAL_CONTROL,
            0,
        ),
        (
            "device trouble",
            ApplicationIin {
                device_trouble: true,
                ..none
            },
            iin1::DEVICE_TROUBLE,
            0,
        ),
        (
            "config corrupt",
            ApplicationIin {
                config_corrupt: true,
                ..none
            },
            0,
            iin2::CONFIG_CORRUPT,
        ),
    ]
}

#[test]
fn application_iin_flags_are_reported_in_solicited_responses() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    let mut seq: u8 = 0;
    for (_, flags, flag_iin1, flag_iin2) in application_iin_flags() {
        harness.application_data.lock().unwrap().application_iin = flags;

        // a response to a READ
        harness.test_request_response(
            &read_class_0(seq),
            &solicited(seq, false, iin1::RESTART | flag_iin1, flag_iin2),
        );
        seq = seq.wrapping_add(1);

        // and the IIN-only answer to an unknown function code
        harness.test_request_response(
            &[0xC0 | seq, 0x70],
            &solicited(
                seq,
                false,
                iin1::RESTART | flag_iin1,
                iin2::NO_FUNC_CODE_SUPPORT | flag_iin2,
            ),
        );
        seq = seq.wrapping_add(1);
    }

    // and none once the application clears them
    harness.application_data.lock().unwrap().application_iin = ApplicationIin::default();
    harness.test_request_response(&read_class_0(seq), &empty_response(seq, 0));
}

#[test]
fn application_iin_flags_are_reported_in_unsolicited_responses() {
    for (case, flags, flag_iin1, flag_iin2) in application_iin_flags() {
        named_case(case, || {
            let mut outstation =
                TestOutstation::with_application(get_default_unsolicited_config(), |data| {
                    data.application_iin = flags;
                });
            let mut harness = outstation.begin();

            // the null unsolicited response at startup
            harness.expect_response(&[0xF0, 0x82, iin1::RESTART | flag_iin1, flag_iin2]);
            harness.check_events(&[Event::EnterUnsolicitedConfirmWait(0)]);
        });
    }
}

// catches a session end that drops the session's unconfirmed events from the IIN: they stay
// written, so the class bit stays clear until a READ selects them again
#[test]
fn the_next_session_still_advertises_the_last_ones_unconfirmed_events() {
    use crate::app::measurement::{BinaryInput, Flags, Time};
    use crate::outstation::database::{Add, BinaryInputConfig, EventClass, Update, UpdateOptions};

    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        db.update(
            0,
            &BinaryInput::new(true, Flags::ONLINE, Time::Synchronized(Timestamp::new(0))),
            UpdateOptions::detect_event(),
        );
    });
    // READ class 1: the response carries the event and asks for a confirm, which never comes
    harness.send_and_process(&[0xC0, 0x01, 60, 2, 0x06]);
    let response = harness.next_response();
    assert_eq!(response.first().map(|x| x & 0x20), Some(0x20), "CON");
    harness.drain_events();

    // the connection is lost, and the next begins another session
    drop(harness);
    let mut harness = outstation.begin();
    // DELAY_MEASURE: IIN1 has RESTART and CLASS_1_EVENTS
    harness.send_and_process(&[0xC1, 0x17]);
    let response = harness.next_response();
    assert_eq!(response.get(2), Some(&0x82));
    harness.drain_events();
}

/// A READ takes the newer of two events, and an update in its confirm wait evicts the older one,
/// which no response carried. The confirm makes room, and the next response still reports the
/// loss, once. Catches a confirm that ends an overflow the master was never told of
#[test]
fn an_overflow_in_a_confirm_wait_is_reported_after_the_confirm_makes_room() {
    let database = DatabaseConfig::new(EventBufferConfig::all_classes(2));
    let mut outstation = TestOutstation::with_database(get_default_config(), database);
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        db.add(0, Some(EventClass::Class1), CounterConfig::default());
        db.update(
            0,
            &Counter::new(1, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
        add_binary_event(db);
    });

    // g2v1, all objects
    harness.test_request_response(
        &read(&[&[2, 1, 0x06]]),
        &g2v1_response(0, iin1::RESTART | iin1::CLASS_1, 0, 0..1),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness.transaction(|db| set_binary(db, 0, false));
    harness.confirm_solicited(0, 1..2, class_1_binaries(1));

    let iin1 = iin1::RESTART | iin1::CLASS_1;
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1, iin2::EVENT_BUFFER_OVERFLOW),
    );
    harness.test_request_response(&read_class_3(2), &solicited(2, false, iin1, 0));
}

/// Catches a discard that ends an overflow no response has reported: the buffer is empty when the
/// next response is built, and it still reports the loss, once
#[test]
fn an_overflow_is_reported_after_a_discard_makes_room() {
    let database = DatabaseConfig::new(EventBufferConfig::all_classes(1));
    let mut outstation = TestOutstation::with_database(get_default_config(), database);
    let mut harness = outstation.begin();
    let discarded = harness.transaction(|db| {
        add_binary_event(db);
        set_binary(db, 0, false);
        db.discard_unselected_events(EventClasses::all())
    });
    assert_eq!(discarded.num_class_1, 1);

    harness.test_request_response(
        &read_class_1(0),
        &empty_response(0, iin2::EVENT_BUFFER_OVERFLOW),
    );
    harness.test_request_response(&read_class_1(1), &empty_response(1, 0));
}
