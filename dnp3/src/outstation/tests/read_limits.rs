// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "tests compute expected counts and fragment sizes"
)]

use crate::outstation::database::DatabaseConfig;

use crate::app::attr::*;
use crate::app::measurement::*;
use crate::app::BufferSize;
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::*;
use crate::outstation::tests::harness::*;
use crate::util::test_support::watchdog;

const UNSOL_G2V1_SEQ1: &[u8] = &[
    0xF1, 0x82, 0x80, 0x00, 0x02, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x81,
];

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

/// the harness's database, selecting up to `max` headers per READ if given
fn database_with_max_read_selection(max: Option<u16>) -> DatabaseConfig {
    match max {
        Some(max) => default_database().max_read_selection(max),
        None => default_database(),
    }
}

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
fn binary_0_response(reported: usize, iin2: u8) -> Vec<u8> {
    let mut response = empty_response(0, iin2).to_vec();
    for _ in 0..reported {
        response.extend_from_slice(BINARY_0_VALUE);
    }
    response
}

async fn test_binary_0_reads(database: DatabaseConfig, count: usize, reported: usize, iin2: u8) {
    let mut harness = new_harness_with(get_default_config(), database);
    harness.handle.database.transaction(add_binary_0);
    harness
        .test_request_response(
            &read_request(READ_BINARY_0, count),
            &binary_0_response(reported, iin2),
        )
        .await;
}

#[tokio::test]
async fn read_with_the_default_header_limit_has_no_error() {
    let max = usize::from(DatabaseConfig::DEFAULT_MAX_READ_SELECTION);
    test_binary_0_reads(database_with_max_read_selection(None), max, max, 0).await;
}

#[tokio::test]
async fn read_past_the_default_header_limit_sets_parameter_error() {
    let max = usize::from(DatabaseConfig::DEFAULT_MAX_READ_SELECTION);
    test_binary_0_reads(
        database_with_max_read_selection(None),
        max + 1,
        max,
        iin2::PARAMETER_ERROR,
    )
    .await;
}

#[tokio::test]
async fn read_header_limit_follows_the_configured_value() {
    test_binary_0_reads(database_with_max_read_selection(Some(100)), 100, 100, 0).await;
    test_binary_0_reads(
        database_with_max_read_selection(Some(100)),
        101,
        100,
        iin2::PARAMETER_ERROR,
    )
    .await;
}

#[tokio::test]
async fn read_header_limit_below_the_default_uses_the_default() {
    let max = usize::from(DatabaseConfig::DEFAULT_MAX_READ_SELECTION);
    test_binary_0_reads(database_with_max_read_selection(Some(10)), max, max, 0).await;
    test_binary_0_reads(
        database_with_max_read_selection(Some(10)),
        max + 1,
        max,
        iin2::PARAMETER_ERROR,
    )
    .await;
}

async fn class_0_read_iin2(count: usize) -> u8 {
    let mut harness = new_harness(get_default_config());
    harness.handle.database.transaction(|db| {
        add_binary_0(db);
        db.add(0, Some(EventClass::Class1), CounterConfig::default());
    });
    harness
        .send_and_process(&read_request(READ_CLASS_0, count))
        .await;
    let response = harness.expect_write().await;
    assert_eq!(response.get(..3), Some([0xC0, 0x81, 0x80].as_slice()));
    response[3]
}

#[tokio::test]
async fn class_0_read_uses_a_static_selection_per_installed_type() {
    // two installed types, so 32 class 0 headers use all 64 static selections
    assert_eq!(class_0_read_iin2(32).await, 0);
    assert_eq!(class_0_read_iin2(33).await, iin2::PARAMETER_ERROR);
}

#[tokio::test]
async fn read_of_event_classes_past_the_header_limit_has_no_error() {
    let mut harness = new_harness(get_default_config());
    let count = usize::from(DatabaseConfig::DEFAULT_MAX_READ_SELECTION) + 1;
    harness
        .test_request_response(&read_request(READ_CLASS_1, count), &empty_response(0, 0))
        .await;
}

/// IIN2 of a READ of `count` copies of `header` that was deferred by an unsolicited confirm wait
async fn deferred_read_iin2(max_read_headers: Option<u16>, header: &[u8], count: usize) -> u8 {
    let response = deferred_read(max_read_headers, |_| {}, header, count).await;
    response[3]
}

/// The response to a READ of `count` copies of `header` that was deferred by an unsolicited
/// confirm wait, after `setup` changes the database
async fn deferred_read(
    max_read_headers: Option<u16>,
    setup: impl FnMut(&mut Database),
    header: &[u8],
    count: usize,
) -> Vec<u8> {
    let mut harness = new_harness_with(
        get_default_unsolicited_config(),
        database_with_max_read_selection(max_read_headers),
    );

    harness.expect_response(&null_unsolicited(0)).await;
    harness.send_and_process(&unsolicited_confirm(0)).await;
    harness
        .test_request_response(ENABLE_UNSOLICITED_SEQ_0, &empty_response(0, 0))
        .await;
    harness.handle.database.transaction(add_binary_event);
    harness.expect_response(UNSOL_G2V1_SEQ1).await;
    harness.handle.database.transaction(setup);

    // deferred until the unsolicited confirm wait ends
    harness.send_and_process(&read_request(header, count)).await;
    harness.expect_no_response();

    tokio::time::pause();
    harness
        .wait_for_events(&[
            Event::EnterUnsolicitedConfirmWait(0),
            Event::UnsolicitedConfirmReceived(0),
            Event::EnterUnsolicitedConfirmWait(1),
            Event::UnsolicitedConfirmTimeout(1, false),
        ])
        .await;
    let response = harness.expect_write().await;
    assert_eq!(response.get(1), Some(&0x81));
    response
}

#[tokio::test]
async fn deferred_read_with_the_default_header_limit_has_no_error() {
    let max = usize::from(DatabaseConfig::DEFAULT_MAX_READ_SELECTION);
    assert_eq!(deferred_read_iin2(None, READ_BINARY_0, max).await, 0);
}

#[tokio::test]
async fn deferred_read_with_the_configured_header_limit_has_no_error() {
    assert_eq!(deferred_read_iin2(Some(100), READ_BINARY_0, 100).await, 0);
}

#[tokio::test]
async fn deferred_read_past_the_configured_header_limit_sets_parameter_error() {
    assert_eq!(
        deferred_read_iin2(Some(100), READ_BINARY_0, 101).await,
        iin2::PARAMETER_ERROR
    );
}

#[tokio::test]
async fn deferred_read_header_limit_below_the_default_uses_the_default() {
    let max = usize::from(DatabaseConfig::DEFAULT_MAX_READ_SELECTION);
    assert_eq!(deferred_read_iin2(Some(10), READ_BINARY_0, max).await, 0);
}

#[tokio::test]
async fn deferred_read_past_the_default_when_configured_below_it_sets_parameter_error() {
    let max = usize::from(DatabaseConfig::DEFAULT_MAX_READ_SELECTION);
    assert_eq!(
        deferred_read_iin2(Some(10), READ_BINARY_0, max + 1).await,
        iin2::PARAMETER_ERROR
    );
}

#[tokio::test]
async fn deferred_read_of_event_classes_at_the_header_limit_has_no_error() {
    let max = usize::from(DatabaseConfig::DEFAULT_MAX_READ_SELECTION);
    assert_eq!(deferred_read_iin2(None, READ_CLASS_1, max).await, 0);
}

#[tokio::test]
async fn deferred_read_header_limit_counts_event_class_headers() {
    let max = usize::from(DatabaseConfig::DEFAULT_MAX_READ_SELECTION);
    assert_eq!(
        deferred_read_iin2(None, READ_CLASS_1, max + 1).await,
        iin2::PARAMETER_ERROR
    );
}

#[tokio::test]
async fn deferred_read_past_the_budget_is_rejected_when_selected() {
    watchdog(async {
        // 1001 binary inputs allow 8008 visits: 9 headers that each visit every point exceed it
        let response = deferred_read(None, add_binary_inputs_from(1, 1000), &[1, 0, 6], 9).await;
        assert_eq!(&response[3..], &[iin2::PARAMETER_ERROR]);
    })
    .await;
}

/// `count` binary inputs from index `start`, with no events
fn add_binary_inputs_from(start: u16, count: u16) -> impl FnMut(&mut Database) {
    move |db| {
        for index in start..start + count {
            db.add(index, None, BinaryInputConfig::default());
        }
    }
}

fn define_serial_number(database: &mut Database) {
    database
        .define_attr(
            AttrProp::default(),
            StringAttr::DeviceSerialNumber.with_value("S"),
        )
        .unwrap();
}

/// g0v248 (device serial number), set 0, visible string "S"
const SERIAL_NUMBER: &[u8] = &[0x00, 0xF8, 0x00, 0x00, 0x00, 0x01, 0x01, b'S'];

async fn test_attribute_reads(database: DatabaseConfig, count: usize, reported: usize, iin2: u8) {
    let mut harness = new_harness_with(get_default_config(), database);
    harness.handle.database.transaction(define_serial_number);
    let mut response = empty_response(0, iin2).to_vec();
    for _ in 0..reported {
        response.extend_from_slice(SERIAL_NUMBER);
    }
    harness
        .test_request_response(&read_request(READ_ALL_ATTRIBUTES_SET_0, count), &response)
        .await;
}

#[tokio::test]
async fn read_of_32_attribute_selections_has_no_error() {
    test_attribute_reads(default_database(), 32, 32, 0).await;
}

#[tokio::test]
async fn read_of_33_attribute_selections_sets_parameter_error() {
    test_attribute_reads(default_database(), 33, 32, iin2::PARAMETER_ERROR).await;
}

#[tokio::test]
async fn attribute_selection_limit_does_not_follow_the_header_limit() {
    test_attribute_reads(
        database_with_max_read_selection(Some(100)),
        33,
        32,
        iin2::PARAMETER_ERROR,
    )
    .await;
}

fn config_with_min_buffer() -> OutstationConfig {
    let mut config = get_default_config();
    config.solicited_buffer_size = BufferSize::min();
    config
}

/// g1v2 values 0 to `count - 1`, 16-bit start/stop, with just RESTART set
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

#[tokio::test]
async fn static_values_that_exactly_fill_a_fragment_are_sent_in_one() {
    let count = g1v2_values_in_min_fragment();
    let mut harness = new_harness(config_with_min_buffer());
    harness
        .handle
        .database
        .transaction(add_binary_inputs(count));

    let mut response = empty_response(0, 0).to_vec();
    response.extend(g1v2_restart_values(0, count));
    assert_eq!(response.len(), <BufferSize>::MIN);
    harness
        .test_request_response(&read_g1v2(0, count - 1), &response)
        .await;
}

#[tokio::test]
async fn static_value_one_byte_past_a_fragment_is_sent_in_the_next() {
    let count = g1v2_values_in_min_fragment() + 1;
    let mut harness = new_harness(config_with_min_buffer());
    harness
        .handle
        .database
        .transaction(add_binary_inputs(count));

    harness.send_and_process(&read_g1v2(0, count - 1)).await;
    // FIR, CON, seq 0
    let mut first = vec![0xA0, 0x81, 0x80, 0x00];
    first.extend(g1v2_restart_values(0, count - 1));
    harness.expect_response(&first).await;
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.send_and_process(&confirm(0)).await;
    harness.check_events(&[Event::SolicitedConfirmReceived(0)]);
    // FIN, seq 1
    let mut last = vec![0x41, 0x81, 0x80, 0x00];
    last.extend(g1v2_restart_values(count - 1, 1));
    harness.expect_response(&last).await;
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

// a response header and two 7-byte attribute headers leave 231 bytes for the two values
const SERIAL_LEN: usize = 115;
const PRODUCT_LEN_TO_FILL: usize = <BufferSize>::MIN - 4 - 7 - 7 - SERIAL_LEN;

#[tokio::test]
async fn attributes_that_exactly_fill_a_fragment_are_sent_in_one() {
    let serial = "S".repeat(SERIAL_LEN);
    let product = "P".repeat(PRODUCT_LEN_TO_FILL);
    let mut harness = new_harness(config_with_min_buffer());
    harness
        .handle
        .database
        .transaction(define_two_strings(&serial, &product));

    let mut response = empty_response(0, 0).to_vec();
    response.extend(encode_string(var::DEVICE_SERIAL_NUMBER, &serial));
    response.extend(encode_string(var::PRODUCT_NAME_AND_MODEL, &product));
    assert_eq!(response.len(), <BufferSize>::MIN);
    harness
        .test_request_response(&[0xC0, 0x01, 0x00, 0xFE, 0x06], &response)
        .await;
}

#[tokio::test]
async fn attribute_one_byte_past_a_fragment_is_sent_in_the_next() {
    let serial = "S".repeat(SERIAL_LEN);
    let product = "P".repeat(PRODUCT_LEN_TO_FILL + 1);
    let mut harness = new_harness(config_with_min_buffer());
    harness
        .handle
        .database
        .transaction(define_two_strings(&serial, &product));

    harness
        .send_and_process(&[0xC0, 0x01, 0x00, 0xFE, 0x06])
        .await;
    // FIR, CON, seq 0
    let mut first = vec![0xA0, 0x81, 0x80, 0x00];
    first.extend(encode_string(var::DEVICE_SERIAL_NUMBER, &serial));
    harness.expect_response(&first).await;
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.send_and_process(&confirm(0)).await;
    harness.check_events(&[Event::SolicitedConfirmReceived(0)]);
    // FIN, seq 1
    let mut last = vec![0x41, 0x81, 0x80, 0x00];
    last.extend(encode_string(var::PRODUCT_NAME_AND_MODEL, &product));
    harness.expect_response(&last).await;
}
