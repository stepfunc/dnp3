// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The limits on what one READ selects, on a READ answered at once and on one the unsolicited
//! confirm wait defers: the header limit, the static selections of a class 0 header, the attribute
//! selections and the visit budget. Past a limit the outstation answers what it selected with
//! PARAMETER_ERROR. Then responses that fill a fragment to the byte

#![expect(
    clippy::arithmetic_side_effects,
    reason = "tests compute expected counts and fragment sizes"
)]

use crate::app::attr::*;
use crate::app::measurement::*;
use crate::app::BufferSize;
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::*;
use crate::outstation::tests::harness::core_harness::{new_harness, new_harness_with};
use crate::outstation::tests::harness::*;
use crate::util::test_support::named_case;

/// g1v0, 8-bit start/stop, 0 to 0
const READ_BINARY_0: &[u8] = &[0x01, 0x00, 0x00, 0x00, 0x00];
/// g1v1, 16-bit start/stop, 0 to 0, value true
const BINARY_0_VALUE: &[u8] = &[0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01];
/// g60v1 (class 0)
const READ_CLASS_0: &[u8] = &[0x3C, 0x01, 0x06];
/// g60v2 (class 1)
const READ_CLASS_1: &[u8] = &[0x3C, 0x02, 0x06];
/// g0v254 (all attributes), 8-bit start/stop, set 0
const READ_ALL_ATTRIBUTES_SET_0: &[u8] = &[0x00, 0xFE, 0x00, 0x00, 0x00];

/// the default header limit
fn default_max() -> usize {
    usize::from(DatabaseConfig::DEFAULT_MAX_READ_SELECTION)
}

/// what a test adds to the database
type Points = fn(&mut Database);

/// the harness's database, selecting up to `max` headers per READ if given
fn database_with_max_read_selection(max: Option<u16>) -> DatabaseConfig {
    match max {
        Some(max) => default_database().max_read_selection(max),
        None => default_database(),
    }
}

/// a READ with sequence number 0 of `count` copies of `header`
fn read_request(header: &[u8], count: usize) -> Vec<u8> {
    let mut request = vec![0xC0, 0x01];
    for _ in 0..count {
        request.extend_from_slice(header);
    }
    request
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
/// and answers the headers past the limit with PARAMETER_ERROR instead of their data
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
            let mut harness = new_harness_with(
                get_default_config(),
                database_with_max_read_selection(limit),
            );
            harness.transaction(add_binary_0);

            harness.test_request_response(
                &read_request(READ_BINARY_0, count),
                &binary_0_response(iin1::RESTART, iin2, reported),
            );
        });
    }
}

#[test]
fn class_0_read_uses_a_static_selection_per_installed_type() {
    // two installed types, so 32 class 0 headers use all 64 static selections
    for (count, iin2) in [(32, 0), (33, iin2::PARAMETER_ERROR)] {
        named_case(count, || {
            let mut harness = new_harness(get_default_config());
            harness.transaction(|db| {
                add_binary_0(db);
                db.add(0, Some(EventClass::Class1), CounterConfig::default());
            });

            harness.send_and_process(&read_request(READ_CLASS_0, count));
            let response = harness.expect_write();
            assert_eq!(response[..4], empty_response(0, iin2));
        });
    }
}

#[test]
fn read_of_event_classes_past_the_header_limit_has_no_error() {
    let max = default_max();
    let mut harness = new_harness(get_default_config());

    harness.test_request_response(&read_request(READ_CLASS_1, max + 1), &empty_response(0, 0));
}

/// `count` binary inputs from index `start`, with no events
fn add_binary_inputs_from(db: &mut Database, start: u16, count: u16) {
    for index in start..start + count {
        db.add(index, None, BinaryInputConfig::default());
    }
}

/// Confirm the null unsolicited response, enable unsolicited responses, and leave a binary input
/// event unconfirmed in an unsolicited response; then add `points`, send `request`, which the
/// unsolicited confirm wait defers, and expect `response` once the wait times out
fn check_deferred_read(limit: Option<u16>, points: Points, request: &[u8], response: &[u8]) {
    let mut harness = new_harness_with(
        get_default_unsolicited_config(),
        database_with_max_read_selection(limit),
    );
    harness.confirm_null_unsolicited();
    harness.enable_unsolicited();
    harness.transaction(add_binary_event);
    harness.expect_response(&unsolicited(1, iin1::RESTART, &g2v1_events(0..1)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    harness.transaction(points);

    harness.send_and_process(request);
    harness.expect_no_response();

    harness.advance_to_next_deadline();
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);
    harness.expect_response(response);
    if response[0] & 0x20 != 0 {
        harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    }
}

/// the class 1 event that the unsolicited response carried, and which its timeout returned
const PENDING: u8 = iin1::RESTART | iin1::CLASS_1;

/// A READ deferred by the unsolicited confirm wait is held to the same header limit when it's
/// answered: a wrong implementation answers it without the limit, or with the default one
#[test]
fn deferred_read_is_held_to_the_header_limit() {
    let max = default_max();
    // (case, the configured header limit, the header the READ repeats, how many times, and the
    // response)
    let cases = [
        (
            "at the default",
            None,
            READ_BINARY_0,
            max,
            binary_0_response(PENDING, 0, max),
        ),
        (
            "at a configured 100",
            Some(100),
            READ_BINARY_0,
            100,
            binary_0_response(PENDING, 0, 100),
        ),
        (
            "past a configured 100",
            Some(100),
            READ_BINARY_0,
            101,
            binary_0_response(PENDING, iin2::PARAMETER_ERROR, 100),
        ),
        (
            "at the default, configured below it",
            Some(10),
            READ_BINARY_0,
            max,
            binary_0_response(PENDING, 0, max),
        ),
        (
            "past the default, configured below it",
            Some(10),
            READ_BINARY_0,
            max + 1,
            binary_0_response(PENDING, iin2::PARAMETER_ERROR, max),
        ),
        (
            "class 1 at the default",
            None,
            READ_CLASS_1,
            max,
            with_objects(solicited(0, true, iin1::RESTART, 0), &g2v1_events(0..1)),
        ),
        (
            "class 1 past the default, since the limit counts event class headers",
            None,
            READ_CLASS_1,
            max + 1,
            with_objects(
                solicited(0, true, iin1::RESTART, iin2::PARAMETER_ERROR),
                &g2v1_events(0..1),
            ),
        ),
    ];

    for (case, limit, header, count, response) in cases {
        named_case(case, || {
            check_deferred_read(limit, |_| {}, &read_request(header, count), &response);
        });
    }
}

#[test]
fn deferred_read_past_the_visit_budget_is_rejected_when_selected() {
    // 1001 binary inputs allow 8008 visits: 9 g1v0 headers that each visit every point exceed it
    check_deferred_read(
        None,
        |db| add_binary_inputs_from(db, 1, 1000),
        &read_request(&[0x01, 0x00, 0x06], 9),
        &solicited(0, false, PENDING, iin2::PARAMETER_ERROR),
    );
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
            let mut harness = new_harness_with(
                get_default_config(),
                database_with_max_read_selection(limit),
            );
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

fn config_with_min_buffer() -> OutstationConfig {
    let mut config = get_default_config();
    config.solicited_buffer_size = BufferSize::min();
    config
}

/// the header of the first of two fragments: FIR and CON, sequence number 0
const FIRST_OF_TWO: [u8; 4] = response_header(0xA0, iin1::RESTART, 0);
/// the header of the last of two fragments: FIN, sequence number 1
const LAST_OF_TWO: [u8; 4] = response_header(0x41, iin1::RESTART, 0);

/// g1v2 values `start` to `start + count - 1`, 16-bit start/stop, with just RESTART set
fn g1v2_restart_values(start: u16, count: u16) -> Vec<u8> {
    let stop = start + count - 1;
    let mut objects = vec![0x01, 0x02, 0x01];
    objects.extend(start.to_le_bytes());
    objects.extend(stop.to_le_bytes());
    objects.extend(std::iter::repeat_n(0x02, count.into()));
    objects
}

fn add_binary_inputs(count: u16) -> impl FnMut(&mut Database) {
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

/// g1v2, 16-bit start/stop
fn read_g1v2(start: u16, stop: u16) -> Vec<u8> {
    let mut request = vec![0xC0, 0x01, 0x01, 0x02, 0x01];
    request.extend(start.to_le_bytes());
    request.extend(stop.to_le_bytes());
    request
}

// a response header and a g1v2 header leave 238 bytes for values in a minimum-sized fragment
fn g1v2_values_in_min_fragment() -> u16 {
    u16::try_from(<BufferSize>::MIN - 4 - 7).unwrap()
}

#[test]
fn static_values_that_exactly_fill_a_fragment_are_sent_in_one() {
    let count = g1v2_values_in_min_fragment();
    let mut harness = new_harness(config_with_min_buffer());
    harness.transaction(add_binary_inputs(count));

    let response = with_objects(empty_response(0, 0), &g1v2_restart_values(0, count));
    assert_eq!(response.len(), <BufferSize>::MIN);
    harness.test_request_response(&read_g1v2(0, count - 1), &response);
}

#[test]
fn static_value_one_byte_past_a_fragment_is_sent_in_the_next() {
    let count = g1v2_values_in_min_fragment() + 1;
    let mut harness = new_harness(config_with_min_buffer());
    harness.transaction(add_binary_inputs(count));

    harness.test_request_response(
        &read_g1v2(0, count - 1),
        &with_objects(FIRST_OF_TWO, &g1v2_restart_values(0, count - 1)),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.send_and_process(&confirm(0));
    harness.check_events(&[
        Event::SolicitedConfirmReceived(0),
        Event::BeginConfirm,
        Event::EndConfirm(empty_buffer_state()),
    ]);
    harness.expect_response(&with_objects(
        LAST_OF_TWO,
        &g1v2_restart_values(count - 1, 1),
    ));
}

fn define_two_strings(serial: &str, product: &str) -> impl FnMut(&mut Database) {
    let serial = serial.to_owned();
    let product = product.to_owned();
    move |db| {
        db.define_attr(
            AttrProp::default(),
            StringAttr::DeviceSerialNumber.with_value(serial.as_str()),
        )
        .unwrap();
        db.define_attr(
            AttrProp::default(),
            StringAttr::ProductNameAndModel.with_value(product.as_str()),
        )
        .unwrap();
    }
}

/// READ g0v254 (all attributes), all objects
const READ_ALL_ATTRIBUTES: &[u8] = &[0xC0, 0x01, 0x00, 0xFE, 0x06];

// a response header and two 7-byte attribute headers leave 231 bytes for the two values
const SERIAL_LEN: usize = 115;
const PRODUCT_LEN_TO_FILL: usize = <BufferSize>::MIN - 4 - 7 - 7 - SERIAL_LEN;

#[test]
fn attributes_that_exactly_fill_a_fragment_are_sent_in_one() {
    let serial = "S".repeat(SERIAL_LEN);
    let product = "P".repeat(PRODUCT_LEN_TO_FILL);
    let mut harness = new_harness(config_with_min_buffer());
    harness.transaction(define_two_strings(&serial, &product));

    let mut response = empty_response(0, 0).to_vec();
    response.extend(encode_string(var::DEVICE_SERIAL_NUMBER, &serial));
    response.extend(encode_string(var::PRODUCT_NAME_AND_MODEL, &product));
    assert_eq!(response.len(), <BufferSize>::MIN);
    harness.test_request_response(READ_ALL_ATTRIBUTES, &response);
}

#[test]
fn attribute_one_byte_past_a_fragment_is_sent_in_the_next() {
    let serial = "S".repeat(SERIAL_LEN);
    let product = "P".repeat(PRODUCT_LEN_TO_FILL + 1);
    let mut harness = new_harness(config_with_min_buffer());
    harness.transaction(define_two_strings(&serial, &product));

    harness.test_request_response(
        READ_ALL_ATTRIBUTES,
        &with_objects(
            FIRST_OF_TWO,
            &encode_string(var::DEVICE_SERIAL_NUMBER, &serial),
        ),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.send_and_process(&confirm(0));
    harness.check_events(&[
        Event::SolicitedConfirmReceived(0),
        Event::BeginConfirm,
        Event::EndConfirm(empty_buffer_state()),
    ]);
    harness.expect_response(&with_objects(
        LAST_OF_TWO,
        &encode_string(var::PRODUCT_NAME_AND_MODEL, &product),
    ));
}
