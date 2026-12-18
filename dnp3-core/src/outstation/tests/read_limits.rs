// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The limits on what one READ selects, the same on a READ answered at once and on one the
//! unsolicited confirm wait holds: the header limit, the static selections of a class 0 header, the
//! attribute selections and the work budget. Past a limit the outstation answers what it selected
//! with PARAMETER_ERROR, and past the work budget, 16 headers of all objects, it answers nothing
//! else, at once or when the wait ends. A held READ that selects nothing is still answered, with
//! its error

use crate::app::attr::*;
use crate::app::measurement::*;
use crate::app::FunctionCode;
use crate::outstation::database::*;
use crate::outstation::tests::harness::*;
use crate::util::test_support::named_case;

/// g1v0, 8-bit start/stop, 0 to 0
const READ_BINARY_0: &[u8] = &[0x01, 0x00, 0x00, 0x00, 0x00];
/// g1v1, 16-bit start/stop, 0 to 0, value true
const BINARY_0_VALUE: &[u8] = &[0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01];
/// g0v254 (all attributes), 8-bit start/stop, set 0
const READ_ALL_ATTRIBUTES_SET_0: &[u8] = &[0x00, 0xFE, 0x00, 0x00, 0x00];

/// the default header limit
fn default_max() -> usize {
    usize::from(DatabaseConfig::DEFAULT_MAX_READ_SELECTION)
}

/// the harness's database, selecting up to `max` headers per READ if given
fn database_with_max_read_selection(max: Option<u16>) -> DatabaseConfig {
    match max {
        Some(max) => default_database().max_read_selection(max),
        None => default_database(),
    }
}

/// a READ with sequence number 0 of `count` copies of `header`
fn read_request(header: &[u8], count: usize) -> Vec<u8> {
    read(&vec![header; count])
}

fn add_binary_0(database: &mut Database) {
    database.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    database.update(
        0,
        &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
        UpdateOptions::no_event(),
    );
}

/// the response to a READ of binary input 0 that reports it `reported` times
fn binary_0_response(iin1: u8, iin2: u8, reported: usize) -> Vec<u8> {
    with_objects(
        solicited(0, false, iin1, iin2),
        &BINARY_0_VALUE.repeat(reported),
    )
}

/// The outstation selects up to the configured number of headers, but no fewer than the default,
/// and answers the headers past the limit with PARAMETER_ERROR instead of their data. A READ's
/// headers don't count toward `max_non_read_headers`, which 200 of them would exceed
#[test]
fn read_header_limit_is_the_configured_value_but_not_below_the_default() {
    let max = default_max();
    // (case, the configured limit, the READ's headers, the headers reported, IIN2)
    let cases = [
        ("at the default", None, max, max, 0),
        (
            "past the default",
            None,
            max + 1,
            max,
            iin2::PARAMETER_ERROR,
        ),
        ("at a configured 100", Some(100), 100, 100, 0),
        // more headers than a request other than a READ may carry
        ("at a configured 200", Some(200), 200, 200, 0),
        (
            "past a configured 100",
            Some(100),
            101,
            100,
            iin2::PARAMETER_ERROR,
        ),
        ("at the default, configured below it", Some(10), max, max, 0),
        (
            "past the default, configured below it",
            Some(10),
            max + 1,
            max,
            iin2::PARAMETER_ERROR,
        ),
    ];

    for (case, limit, count, reported, iin2) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::with_database(
                get_default_config(),
                database_with_max_read_selection(limit),
            );
            let mut harness = outstation.begin();
            harness.transaction(add_binary_0);

            harness.test_request_response(
                &read_request(READ_BINARY_0, count),
                &binary_0_response(iin1::RESTART, iin2, reported),
            );
        });
    }
}

/// Catches a class 0 header that takes one static selection, rather than one for each type
/// installed, which fits the READ one selection over
#[test]
fn class_0_read_uses_a_static_selection_per_installed_type() {
    // two installed types, so class 0 takes 2 of the 64 static selections
    for (ranges, iin2) in [(62, 0), (63, iin2::PARAMETER_ERROR)] {
        named_case(ranges, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(|db| {
                add_binary_0(db);
                db.add(0, Some(EventClass::Class1), CounterConfig::default());
            });

            let mut headers = vec![READ_BINARY_0; ranges];
            headers.push(header::CLASS_0);
            harness.send_and_process(&read(&headers));
            let response = harness.next_response();
            assert_eq!(response[..4], empty_response(0, iin2));
        });
    }
}

/// g34v1 (analog input dead bands), all objects
const READ_DEAD_BANDS: &[u8] = &[34, 1, 0x06];

/// A dead band header past a full static selection gets PARAMETER_ERROR, as every other static
/// type does. Catches the dead band selection, which checks the limit apart from the other types,
/// passing over a full selection without the error
#[test]
fn dead_band_read_past_a_full_selection_is_a_parameter_error() {
    // the ranges take 63 or all 64 static selections
    for (ranges, iin2) in [(63, 0), (64, iin2::PARAMETER_ERROR)] {
        named_case(ranges, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(|db| {
                add_binary_0(db);
                db.add(0, Some(EventClass::Class1), AnalogInputConfig::default());
            });

            let mut headers = vec![READ_BINARY_0; ranges];
            headers.push(READ_DEAD_BANDS);
            harness.send_and_process(&read(&headers));
            let response = harness.next_response();
            assert_eq!(response[..4], empty_response(0, iin2));
        });
    }
}

/// An event class header past the header limit gets PARAMETER_ERROR, and its event stays pending,
/// at once as when held. Catches a READ answered at once that counts only its static selections,
/// which reports the event without an error
#[test]
fn read_of_an_event_class_past_the_header_limit_is_a_parameter_error() {
    let mut headers = vec![READ_BINARY_0; default_max()];
    headers.push(header::CLASS_1);
    check_read_at_once_and_held(
        None,
        &read(&headers),
        &binary_0_response(PENDING, iin2::PARAMETER_ERROR, default_max()),
        false,
    );
}

/// A READ is answered with 16,384 units of work and rejected whole with one more, with nothing but
/// PARAMETER_ERROR. A header READ doesn't support costs its shape, and isn't reported in a
/// rejection. Catches an off-by-one at the budget, a READ that isn't priced, an unsupported header
/// priced as nothing, and a rejection that reports what it selected or the unsupported header
#[test]
fn read_is_answered_up_to_the_work_budget() {
    // g13v1, all objects: binary output command events, which READ doesn't support
    const COMMAND_EVENTS: &[u8] = &[13, 1, 0x06];
    // (case, the headers at the budget, the IIN2 and the objects they're answered with)
    let cases = [
        (
            "binary inputs",
            vec![header::ALL_BINARY; 16],
            0,
            BINARY_0_VALUE.repeat(16),
        ),
        (
            "with unsupported headers",
            [vec![header::ALL_BINARY], vec![COMMAND_EVENTS; 15]].concat(),
            iin2::OBJECT_UNKNOWN,
            BINARY_0_VALUE.to_vec(),
        ),
    ];
    for (case, at_budget, iin2, objects) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(add_binary_0);

            harness.test_request_response(
                &read(&at_budget),
                &with_objects(solicited(0, false, iin1::RESTART, iin2), &objects),
            );
            let over = [at_budget.as_slice(), &[READ_BINARY_0]].concat();
            harness.test_request_response(&read(&over), &empty_response(0, iin2::PARAMETER_ERROR));
        });
    }
}

/// A READ's headers past the selection limit are priced too, all of them: 64 single-point ranges
/// fill the selections, and 64 headers of all objects after them ask for 65,600 units of work in
/// all. Catches pricing only the headers that are selected, and work added up in 16 bits, which
/// would wrap to 64
#[test]
fn read_past_the_selection_limit_is_priced_whole() {
    let max = default_max();
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(add_binary_0);

    let mut headers = vec![READ_BINARY_0; max];
    headers.extend(vec![header::ALL_BINARY; max]);
    harness.test_request_response(&read(&headers), &empty_response(0, iin2::PARAMETER_ERROR));
}

/// The READ of certification procedure 8.20.2 ("Multiple Object Types"): one header of all objects
/// for each point type with events, then each with static values, is admitted, exactly at the
/// work budget, and answered with no IIN2 bit when every type is installed. Catches a budget
/// smaller than 16 headers of all objects
#[test]
fn certification_multiple_object_types_read_is_answered_within_the_budget() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        db.add(
            0,
            Some(EventClass::Class1),
            DoubleBitBinaryInputConfig::default(),
        );
        db.add(
            0,
            Some(EventClass::Class1),
            BinaryOutputStatusConfig::default(),
        );
        db.add(0, Some(EventClass::Class1), CounterConfig::default());
        db.add(0, Some(EventClass::Class1), FrozenCounterConfig::default());
        db.add(0, Some(EventClass::Class1), AnalogInputConfig::default());
        db.add(
            0,
            Some(EventClass::Class1),
            AnalogOutputStatusConfig::default(),
        );
        db.add(0, Some(EventClass::Class1), OctetStringConfig::default());
    });

    let events = [2, 4, 11, 22, 23, 32, 42, 111];
    let values = [1, 3, 10, 20, 21, 30, 40, 110];
    let headers: Vec<[u8; 3]> = events
        .iter()
        .chain(values.iter())
        .map(|group| [*group, 0, 0x06])
        .collect();
    let headers: Vec<&[u8]> = headers.iter().map(|header| header.as_slice()).collect();
    harness.send_and_process(&read(&headers));
    let response = harness.next_response();
    assert_eq!(response[..4], empty_response(0, 0));
}

/// Send `request` to an outstation with binary input 0 and a class 1 event of it, whose header
/// limit is `limit` if given, and expect `response`, then the application asked for the time if
/// `asks_time`: once answered at once, in idle, and once held by the unsolicited confirm wait of a
/// response that carried the event, until the wait times out, which returns the event. A READ
/// answers the same either way
fn check_read_at_once_and_held(
    limit: Option<u16>,
    request: &[u8],
    response: &[u8],
    asks_time: bool,
) {
    let database = database_with_max_read_selection(limit);
    let mut events = Vec::new();
    if asks_time {
        events.push(Event::CurrentTime);
    }
    if response[0] & 0x20 != 0 {
        events.push(Event::EnterSolicitedConfirmWait(0));
    }

    named_case("at once", || {
        let mut outstation = TestOutstation::with_database(get_default_config(), database);
        let mut harness = outstation.begin();
        harness.transaction(add_binary_event);

        harness.test_request_response(request, response);
        harness.check_events(&events);
    });
    named_case("held", || {
        let mut outstation =
            TestOutstation::with_database(get_default_unsolicited_config(), database);
        let mut harness = outstation.begin_unsolicited();
        harness.send_unsolicited_event();

        harness.test_request_no_response(request);
        harness.advance_to_next_deadline();
        harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);
        harness.expect_response(response);
        harness.check_events(&events);
    });
}

/// the class 1 event that no response has carried, or whose unsolicited response timed out
const PENDING: u8 = iin1::RESTART | iin1::CLASS_1;

/// A READ held by the unsolicited confirm wait has the header limit of one answered at once: a
/// wrong implementation answers it without the limit, or with the default one
#[test]
fn read_at_once_or_held_has_the_configured_header_limit() {
    let max = default_max();
    // (case, the configured header limit, how many times the READ repeats binary input 0, and the
    // response)
    let cases = [
        (
            "at the default",
            None,
            max,
            binary_0_response(PENDING, 0, max),
        ),
        (
            "at a configured 100",
            Some(100),
            100,
            binary_0_response(PENDING, 0, 100),
        ),
        (
            "past a configured 100",
            Some(100),
            101,
            binary_0_response(PENDING, iin2::PARAMETER_ERROR, 100),
        ),
        (
            "at the default, configured below it",
            Some(10),
            max,
            binary_0_response(PENDING, 0, max),
        ),
        (
            "past the default, configured below it",
            Some(10),
            max + 1,
            binary_0_response(PENDING, iin2::PARAMETER_ERROR, max),
        ),
    ];

    for (case, limit, count, response) in cases {
        named_case(case, || {
            check_read_at_once_and_held(
                limit,
                &read_request(READ_BINARY_0, count),
                &response,
                false,
            );
        });
    }
}

/// A READ's header limit counts an event class header before the ranges, at once as when held:
/// catches the event class header left out of the count, which answers every range after it (as
/// a READ answered at once that counts only its static selections does)
#[test]
fn read_counts_an_event_class_header_toward_the_header_limit() {
    let max = default_max();
    let class_1_then = |ranges| {
        let mut headers = vec![header::CLASS_1];
        headers.extend(vec![READ_BINARY_0; ranges]);
        read(&headers)
    };
    let events_and = |ranges, iin2| {
        let objects = [g2v1_events(0..1), BINARY_0_VALUE.repeat(ranges)].concat();
        with_objects(solicited(0, true, iin1::RESTART, iin2), &objects)
    };
    // (case, the request and the response)
    let cases = [
        (
            "class 1 first, at the default",
            class_1_then(max - 1),
            events_and(max - 1, 0),
        ),
        (
            "class 1 first, past the default",
            class_1_then(max),
            events_and(max - 1, iin2::PARAMETER_ERROR),
        ),
    ];
    for (case, request, response) in cases {
        named_case(case, || {
            check_read_at_once_and_held(None, &request, &response, false)
        });
    }
}

/// An attribute header that READ doesn't support takes none of a READ's header slots, at once as
/// when held, so the headers after it are all answered, with PARAMETER_ERROR for it. Catches the
/// header kept in the queue until it's selected, which drops the last of the headers that fill it
#[test]
fn read_keeps_no_header_slot_for_an_unsupported_attribute_header() {
    let max = default_max();
    // g0v240 with all objects, which only g0v254 and g0v255 may use, then the most headers
    let mut headers: Vec<&[u8]> = vec![&[0x00, 0xF0, 0x06]];
    headers.extend(core::iter::repeat_n(READ_BINARY_0, max));
    let request = read(&headers);
    check_read_at_once_and_held(
        None,
        &request,
        &binary_0_response(PENDING, iin2::PARAMETER_ERROR, max),
        false,
    );
}

/// A READ that selects nothing is still answered, with the error its selection found, at once as
/// when held: catches a held READ dropped when it queued no header, and a selection error reported
/// as another
#[test]
fn read_that_selects_nothing_is_answered_with_its_error() {
    // (case, the request and the IIN2 of the response)
    let cases = [
        (
            "g13v1 only, which isn't supported",
            read_request(&[0x0D, 0x01, 0x06], 1),
            iin2::OBJECT_UNKNOWN,
        ),
        (
            "g3v0 with no double-bit inputs",
            read_request(&[0x03, 0x00, 0x06], 1),
            iin2::OBJECT_UNKNOWN,
        ),
    ];

    for (case, request, iin2) in cases {
        named_case(case, || {
            check_read_at_once_and_held(None, &request, &solicited(0, false, PENDING, iin2), false);
        });
    }
}

/// the three event class headers, then `ranges` single-point ranges of binary input 0
fn classes_then_ranges(ranges: usize) -> Vec<&'static [u8]> {
    let mut headers = vec![header::CLASS_1, header::CLASS_2, header::CLASS_3];
    headers.extend(vec![READ_BINARY_0; ranges]);
    headers
}

/// the response with CON to a READ that reports the class 1 event of binary input 0, then its
/// value `values` times
fn event_and_values(iin2: u8, values: usize) -> Vec<u8> {
    let objects = [g2v1_events(0..1), BINARY_0_VALUE.repeat(values)].concat();
    with_objects(solicited(0, true, iin1::RESTART, iin2), &objects)
}

/// Every header READ supports takes one of the header limit's slots, whatever it selects, at once
/// as when held: the three event class headers and 61 ranges are answered whole, and with one more
/// range the last is left out with PARAMETER_ERROR. Catches a READ answered at once that counts
/// only its static selections, which answers the 62nd range without an error, and a limit off by
/// one either way
#[test]
fn event_class_headers_take_header_slots_at_once_and_held() {
    // (case, the ranges, the IIN2 and the values reported)
    let cases = [
        ("at the limit", 61, 0, 61),
        ("past the limit", 62, iin2::PARAMETER_ERROR, 61),
    ];
    for (case, ranges, iin2, values) in cases {
        named_case(case, || {
            check_read_at_once_and_held(
                None,
                &read(&classes_then_ranges(ranges)),
                &event_and_values(iin2, values),
                false,
            );
        });
    }
}

/// g50v1 with a 1-byte count of 1
const READ_TIME: &[u8] = &[50, 1, 0x07, 1];

/// A time header within the header limit asks the application for the time, and one past it
/// doesn't, at once as when held: the application has no time, so the header within the limit is
/// answered with OBJECT_UNKNOWN, and the one past it with PARAMETER_ERROR. Catches the time asked
/// for a header past the limit, a READ answered at once that counts only its static selections,
/// which answers the time header past the limit, and a limit off by one
#[test]
fn time_header_past_the_header_limit_does_not_ask_for_the_time() {
    // (case, the ranges before the time header, the IIN2, the values reported, and whether the
    // application is asked for the time)
    let cases = [
        ("at the limit", 60, iin2::OBJECT_UNKNOWN, 60, true),
        ("past the limit", 61, iin2::PARAMETER_ERROR, 61, false),
    ];
    for (case, ranges, iin2, values, asks_time) in cases {
        named_case(case, || {
            let mut headers = classes_then_ranges(ranges);
            headers.push(READ_TIME);
            check_read_at_once_and_held(
                None,
                &read(&headers),
                &event_and_values(iin2, values),
                asks_time,
            );
        });
    }
}

/// A READ over budget in the unsolicited confirm wait is held like any READ there (TB2015-002a rule
/// 16), in place of the READ held before it, and answered with PARAMETER_ERROR alone when the wait
/// ends: at the timeout of a response with events, which then isn't retried; at that response's
/// confirm; and at the timeout of the null response, which is sent again after it. Catches the
/// rejection answered at once, which also lets the timeout retry the response, and a held
/// rejection that keeps the READ held before it, which answers that READ
#[test]
fn read_over_budget_in_the_unsolicited_confirm_wait_is_held_until_the_wait_ends() {
    // 17 headers of all objects ask for 17,408 units of work
    let over_budget = app_request(FunctionCode::Read, 2, &vec![header::ALL_BINARY; 17]);
    let rejected = |iin1| solicited(2, false, iin1, iin2::PARAMETER_ERROR);

    named_case("timeout of a response with events", || {
        let mut outstation = TestOutstation::new(get_default_unsolicited_config());
        let mut harness = outstation.begin_unsolicited();
        harness.send_unsolicited_event();
        harness.test_request_no_response(&read_class_0(1));
        harness.test_request_no_response(&over_budget);

        harness.advance_to_next_deadline();
        harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);
        harness.expect_response(&rejected(PENDING));
    });

    named_case("confirm of a response with events", || {
        let mut outstation = TestOutstation::new(get_default_unsolicited_config());
        let mut harness = outstation.begin_unsolicited();
        harness.send_unsolicited_event();
        harness.test_request_no_response(&read_class_0(1));
        harness.test_request_no_response(&over_budget);

        harness.confirm_unsolicited(1, 0..1, empty_buffer_state());
        harness.expect_response(&rejected(iin1::RESTART));
    });

    named_case("timeout of the null response", || {
        let mut outstation = TestOutstation::new(get_default_unsolicited_config());
        let mut harness = outstation.begin();
        harness.expect_response(&null_unsolicited(0));
        harness.check_events(&[Event::EnterUnsolicitedConfirmWait(0)]);
        harness.test_request_no_response(&read_class_0(1));
        harness.test_request_no_response(&over_budget);

        harness.advance_to_next_deadline();
        harness.check_events(&[Event::UnsolicitedConfirmTimeout(0, false)]);
        harness.expect_response(&rejected(iin1::RESTART));
        harness.expect_response(&null_unsolicited(1));
        harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    });
}

/// g0v248 (device serial number), set 0, visible string "S"
const SERIAL_NUMBER: &[u8] = &[0x00, 0xF8, 0x00, 0x00, 0x00, 0x01, 0x01, b'S'];

/// The outstation selects up to 32 attributes, whatever the header limit, and answers the rest
/// with PARAMETER_ERROR
#[test]
fn attribute_selection_limit_is_32_and_does_not_follow_the_header_limit() {
    // (case, the configured header limit, the READ's headers, the headers reported, IIN2)
    let cases = [
        ("32 selections", None, 32, 32, 0),
        ("33 selections", None, 33, 32, iin2::PARAMETER_ERROR),
        (
            "33 selections with a header limit of 100",
            Some(100),
            33,
            32,
            iin2::PARAMETER_ERROR,
        ),
    ];

    for (case, limit, count, reported, iin2) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::with_database(
                get_default_config(),
                database_with_max_read_selection(limit),
            );
            let mut harness = outstation.begin();
            harness.transaction(|db| {
                db.define_attr(
                    AttrProp::default(),
                    StringAttr::DeviceSerialNumber.with_value("S"),
                )
                .unwrap();
            });

            harness.test_request_response(
                &read_request(READ_ALL_ATTRIBUTES_SET_0, count),
                &with_objects(empty_response(0, iin2), &SERIAL_NUMBER.repeat(reported)),
            );
        });
    }
}
