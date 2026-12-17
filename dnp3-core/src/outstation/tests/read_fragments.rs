// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Where a READ response, or a series of unsolicited responses, splits into fragments: events,
//! static data and attributes that exactly fill a fragment or are one byte past it, CTOs of
//! events with relative times, and which fragments ask for a confirm

#![expect(
    clippy::arithmetic_side_effects,
    reason = "tests compute expected counts and fragment sizes"
)]

use core::ops::Range;

use crate::app::attr::*;
use crate::app::measurement::*;
use crate::app::BufferSize;
use crate::outstation::database::*;
use crate::outstation::tests::harness::*;
use crate::outstation::PointType;
use crate::util::test_support::named_case;

/// g110v0 (all static octet strings)
const ALL_STATIC_OCTET_STRINGS: &[u8] = &[110, 0, 0x06];

/// binary flags: ONLINE and state true
const BINARY_TRUE: u8 = 0x81;

/// an outstation whose solicited fragments are `size` bytes, buffering 100 events of each class
fn outstation_with_buffer(size: usize) -> TestOutstation {
    let mut config = get_default_config();
    config.solicited_buffer_size = BufferSize::saturating(size);
    TestOutstation::with_database(
        config,
        DatabaseConfig::new(EventBufferConfig::all_classes(100)),
    )
}

/// the fragment size that g2v1 events 0 to `count - 1` exactly fill
fn exact_fragment_for_events(count: u16) -> usize {
    4 + 5 + 3 * usize::from(count)
}

/// a response with no IIN2 bits and the objects of each header
fn response(control: u8, iin1: u8, objects: &[&[u8]]) -> Vec<u8> {
    let mut response = response_header(control, iin1, 0).to_vec();
    for object in objects {
        response.extend_from_slice(object);
    }
    response
}

/// g20v1 values of 0 with RESTART, 16-bit start/stop
fn g20v1_restart_values(start: u16, count: u16) -> Vec<u8> {
    let stop = start + count - 1;
    let mut bytes = vec![0x14, 0x01, 0x01];
    bytes.extend(start.to_le_bytes());
    bytes.extend(stop.to_le_bytes());
    for _ in 0..count {
        bytes.extend([RESTART_FLAG, 0x00, 0x00, 0x00, 0x00]);
    }
    bytes
}

fn define_serial_number(db: &mut Database, value: &str) {
    db.define_attr(
        AttrProp::default(),
        StringAttr::DeviceSerialNumber.with_value(value),
    )
    .unwrap();
}

fn add_oversize_octet_string(db: &mut Database) {
    assert!(db.add(0, None, OctetStringConfig::default()));
    db.update(
        0,
        &OctetString::new(&[7; 255]).unwrap(),
        UpdateOptions::no_event(),
    );
}

/// expect the first fragment of a series, then confirm it
fn expect_first_and_confirm(
    harness: &mut CoreHarness,
    first: &[u8],
    cleared: Range<u64>,
    remaining: Remaining,
) {
    harness.expect_response(first);
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness.confirm_solicited(0, cleared, remaining);
}

// ---------- an octet string too large for any fragment ----------

#[test]
fn unreadable_octet_string_ends_read_without_confirm() {
    let mut outstation = outstation_with_buffer(<BufferSize>::MIN);
    let mut harness = outstation.begin();
    harness.transaction(add_oversize_octet_string);

    harness.test_request_response(
        &read(&[ALL_STATIC_OCTET_STRINGS]),
        &empty_response(0, iin2::PARAMETER_ERROR),
    );
}

/// Catches the answer to a READ that can't make progress reporting IIN2.2 alone, dropping the
/// IIN2.1 of the request's unsupported header
#[test]
fn unreadable_octet_string_keeps_the_errors_of_the_other_headers() {
    let mut outstation = outstation_with_buffer(<BufferSize>::MIN);
    let mut harness = outstation.begin();
    harness.transaction(add_oversize_octet_string);

    harness.test_request_response(
        &read(&[&[13, 1, 0x06], ALL_STATIC_OCTET_STRINGS]),
        &empty_response(0, iin2::OBJECT_UNKNOWN | iin2::PARAMETER_ERROR),
    );
}

#[test]
fn unreadable_octet_string_ends_later_fragment_without_confirm() {
    let mut outstation = outstation_with_buffer(<BufferSize>::MIN);
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        db.add(0, None, BinaryInputConfig::default());
        add_oversize_octet_string(db);
    });

    let binary = g1v2(0, 0);
    harness.send_and_process(&read(&[&binary, ALL_STATIC_OCTET_STRINGS]));
    harness.expect_response(&response(
        FIR_CON,
        iin1::RESTART,
        &[&g1v2_values(0, &[RESTART_FLAG])],
    ));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.confirm_solicited(0, 0..0, empty_buffer_state());
    harness.expect_response(&response_header(
        FIN | 1,
        iin1::RESTART,
        iin2::PARAMETER_ERROR,
    ));

    harness.test_request_response(
        &read(&[&binary]),
        &response(FIR_FIN, iin1::RESTART, &[&g1v2_values(0, &[RESTART_FLAG])]),
    );
}

// ---------- events, then static data or attributes ----------

/// what a READ asks for after class 1 events: its header, whether the outstation has the serial
/// number attribute "S", and the objects it reads
fn what_follows_events() -> [(&'static str, Vec<u8>, bool, Vec<u8>); 2] {
    [
        (
            "static data",
            g1v2(0, 0),
            false,
            g1v2_values(0, &[BINARY_TRUE]),
        ),
        (
            "attributes",
            header::ALL_ATTRIBUTES.to_vec(),
            true,
            encode_string(var::DEVICE_SERIAL_NUMBER, "S"),
        ),
    ]
}

/// The fragment the events exactly fill asks for a confirm and isn't the last, and the next
/// carries what follows them, without a confirm since it has no events
#[test]
fn events_that_exactly_fill_a_fragment_leave_what_follows_for_the_next() {
    let count = EVENTS_IN_MIN_FRAGMENT;
    assert_eq!(exact_fragment_for_events(count), <BufferSize>::MIN);

    for (case, following, serial_number, objects) in what_follows_events() {
        named_case(case, || {
            let mut outstation = outstation_with_buffer(<BufferSize>::MIN);
            let mut harness = outstation.begin();
            harness.transaction(|db| {
                add_binaries(db, count, count);
                if serial_number {
                    define_serial_number(db, "S");
                }
            });

            harness.send_and_process(&read(&[header::CLASS_1, &following]));
            let first = response(FIR_CON, iin1::RESTART, &[&g2v1_events(0..count)]);
            assert_eq!(first.len(), <BufferSize>::MIN);
            expect_first_and_confirm(&mut harness, &first, 0..count.into(), empty_buffer_state());

            harness.expect_response(&response(FIN | 1, iin1::RESTART, &[&objects]));
        });
    }
}

// a response header, a g2v1 header and this many binary events leave 11 bytes in a fragment of
// `COUNTER_ONE_BYTE_SHORT`, one byte short of a g22v1 header and counter event but enough for the
// static value or attribute that follows it
const BINARIES_BEFORE_COUNTER: u16 = 77;
const COUNTER_ONE_BYTE_SHORT: usize = 4 + 5 + 3 * 77 + 12 - 1;

/// binary inputs 0 to `BINARIES_BEFORE_COUNTER - 1` and then counter 0, each with an event
fn add_binary_events_then_a_counter_event(db: &mut Database) {
    add_binaries(db, BINARIES_BEFORE_COUNTER, BINARIES_BEFORE_COUNTER);
    db.add(0, Some(EventClass::Class1), CounterConfig::default());
    db.update(
        0,
        &Counter::new(1, Flags::ONLINE, Time::synchronized(0)),
        UpdateOptions::default(),
    );
}

/// g22v1 event for counter 0 with value 1 and flags ONLINE
const COUNTER_0_EVENT: &[u8] = &[
    0x16, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00,
];

/// An event that doesn't fit isn't passed over for what follows the events, which would fit
#[test]
fn event_one_byte_past_a_fragment_moves_to_the_next_ahead_of_what_follows() {
    let binaries = BINARIES_BEFORE_COUNTER;
    let counter_id = u64::from(binaries);

    for (case, following, serial_number, objects) in what_follows_events() {
        named_case(case, || {
            let mut outstation = outstation_with_buffer(COUNTER_ONE_BYTE_SHORT);
            let mut harness = outstation.begin();
            harness.transaction(|db| {
                add_binary_events_then_a_counter_event(db);
                if serial_number {
                    define_serial_number(db, "S");
                }
            });

            harness.send_and_process(&read(&[header::CLASS_1, &following]));
            let first = response(
                FIR_CON,
                iin1::RESTART | iin1::CLASS_1,
                &[&g2v1_events(0..binaries)],
            );
            expect_first_and_confirm(
                &mut harness,
                &first,
                0..binaries.into(),
                buffer_state(1, EventClass::Class1, PointType::Counter),
            );

            harness.expect_response(&response(
                FIN_CON | 1,
                iin1::RESTART,
                &[COUNTER_0_EVENT, &objects],
            ));
            harness.confirm_solicited(1, counter_id..counter_id + 1, empty_buffer_state());
        });
    }
}

/// flags of binaries 0 to `count - 1` where only binary 0 was updated
fn first_binary_true(count: u16) -> Vec<u8> {
    let mut flags = vec![RESTART_FLAG; count.into()];
    flags[0] = BINARY_TRUE;
    flags
}

// a response header, one g2v1 event and a g1v2 header leave room for this many static values in
// a minimum fragment
const VALUES_AFTER_ONE_EVENT: u16 = 230;

#[test]
fn an_event_and_static_data_that_exactly_fill_a_fragment_are_sent_in_one() {
    let count = VALUES_AFTER_ONE_EVENT;
    let mut outstation = outstation_with_buffer(<BufferSize>::MIN);
    let mut harness = outstation.begin();
    harness.transaction(|db| add_binaries(db, count, 1));

    let expected = response(
        FIR_FIN_CON,
        iin1::RESTART,
        &[
            &g2v1_events(0..1),
            &g1v2_values(0, &first_binary_true(count)),
        ],
    );
    assert_eq!(expected.len(), <BufferSize>::MIN);
    harness.test_request_response(&read(&[header::CLASS_1, &g1v2(0, count - 1)]), &expected);
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness.confirm_solicited(0, 0..1, empty_buffer_state());
}

#[test]
fn static_value_one_byte_past_an_event_fragment_is_sent_in_the_next() {
    let count = VALUES_AFTER_ONE_EVENT + 1;
    let mut outstation = outstation_with_buffer(<BufferSize>::MIN);
    let mut harness = outstation.begin();
    harness.transaction(|db| add_binaries(db, count, 1));

    harness.send_and_process(&read(&[header::CLASS_1, &g1v2(0, count - 1)]));
    let flags = first_binary_true(count);
    let first = response(
        FIR_CON,
        iin1::RESTART,
        &[
            &g2v1_events(0..1),
            &g1v2_values(0, &flags[..flags.len() - 1]),
        ],
    );
    assert_eq!(first.len(), <BufferSize>::MIN);
    expect_first_and_confirm(&mut harness, &first, 0..1, empty_buffer_state());

    // no events, so no confirm
    harness.expect_response(&response(
        FIN | 1,
        iin1::RESTART,
        &[&g1v2_values(count - 1, &[RESTART_FLAG])],
    ));
}

// ---------- static data, then attributes ----------

// a response header, a g1v2 header and a 1-character serial number attribute leave room for this
// many static values in a minimum fragment
const VALUES_BEFORE_ONE_ATTRIBUTE: u16 = 230;

#[test]
fn static_data_and_an_attribute_that_exactly_fill_a_fragment_are_sent_in_one() {
    let count = VALUES_BEFORE_ONE_ATTRIBUTE;
    let mut outstation = outstation_with_buffer(<BufferSize>::MIN);
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        add_binaries(db, count, 0);
        define_serial_number(db, "S");
    });

    let expected = response(
        FIR_FIN,
        iin1::RESTART,
        &[
            &g1v2_values(0, &vec![RESTART_FLAG; count.into()]),
            &encode_string(var::DEVICE_SERIAL_NUMBER, "S"),
        ],
    );
    assert_eq!(expected.len(), <BufferSize>::MIN);
    harness.test_request_response(
        &read(&[&g1v2(0, count - 1), header::ALL_ATTRIBUTES]),
        &expected,
    );
}

#[test]
fn attribute_one_byte_past_a_static_fragment_is_sent_in_the_next() {
    let count = VALUES_BEFORE_ONE_ATTRIBUTE;
    let mut outstation = outstation_with_buffer(<BufferSize>::MIN);
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        add_binaries(db, count, 0);
        define_serial_number(db, "SN");
    });

    harness.send_and_process(&read(&[&g1v2(0, count - 1), header::ALL_ATTRIBUTES]));
    let first = response(
        FIR_CON,
        iin1::RESTART,
        &[&g1v2_values(0, &vec![RESTART_FLAG; count.into()])],
    );
    expect_first_and_confirm(&mut harness, &first, 0..0, empty_buffer_state());

    harness.expect_response(&response(
        FIN | 1,
        iin1::RESTART,
        &[&encode_string(var::DEVICE_SERIAL_NUMBER, "SN")],
    ));
}

fn define_product_name(db: &mut Database, value: &str) {
    db.define_attr(
        AttrProp::default(),
        StringAttr::ProductNameAndModel.with_value(value),
    )
    .unwrap();
}

// a response header and two 7-byte attribute headers leave 231 bytes for the values of a serial
// number and a product name
const SERIAL_LEN: usize = 115;
const PRODUCT_LEN_TO_FILL: usize = <BufferSize>::MIN - 4 - 7 - 7 - SERIAL_LEN;

#[test]
fn attributes_that_exactly_fill_a_fragment_are_sent_in_one() {
    let serial = "S".repeat(SERIAL_LEN);
    let product = "P".repeat(PRODUCT_LEN_TO_FILL);
    let mut outstation = outstation_with_buffer(<BufferSize>::MIN);
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        define_serial_number(db, &serial);
        define_product_name(db, &product);
    });

    let expected = response(
        FIR_FIN,
        iin1::RESTART,
        &[
            &encode_string(var::DEVICE_SERIAL_NUMBER, &serial),
            &encode_string(var::PRODUCT_NAME_AND_MODEL, &product),
        ],
    );
    assert_eq!(expected.len(), <BufferSize>::MIN);
    harness.test_request_response(&read(&[header::ALL_ATTRIBUTES]), &expected);
}

#[test]
fn attribute_one_byte_past_a_fragment_is_sent_in_the_next() {
    let serial = "S".repeat(SERIAL_LEN);
    let product = "P".repeat(PRODUCT_LEN_TO_FILL + 1);
    let mut outstation = outstation_with_buffer(<BufferSize>::MIN);
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        define_serial_number(db, &serial);
        define_product_name(db, &product);
    });

    harness.send_and_process(&read(&[header::ALL_ATTRIBUTES]));
    let first = response(
        FIR_CON,
        iin1::RESTART,
        &[&encode_string(var::DEVICE_SERIAL_NUMBER, &serial)],
    );
    expect_first_and_confirm(&mut harness, &first, 0..0, empty_buffer_state());

    // no events, so no confirm
    harness.expect_response(&response(
        FIN | 1,
        iin1::RESTART,
        &[&encode_string(var::PRODUCT_NAME_AND_MODEL, &product)],
    ));
}

// a response header and a g20v1 header leave room for this many 5-byte values in a minimum
// fragment
const COUNTERS_IN_MIN_FRAGMENT: u16 = 47;

#[test]
fn class_0_and_attributes_span_fragments_without_a_confirm_for_the_last() {
    let count = 2 * COUNTERS_IN_MIN_FRAGMENT + 6;
    let mut outstation = outstation_with_buffer(<BufferSize>::MIN);
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        for index in 0..count {
            db.add(index, Some(EventClass::Class1), CounterConfig::default());
        }
        define_serial_number(db, "S");
    });

    harness.send_and_process(&read(&[header::CLASS_0, header::ALL_ATTRIBUTES]));
    let first = response(
        FIR_CON,
        iin1::RESTART,
        &[&g20v1_restart_values(0, COUNTERS_IN_MIN_FRAGMENT)],
    );
    expect_first_and_confirm(&mut harness, &first, 0..0, empty_buffer_state());

    harness.expect_response(&response(
        CON | 1,
        iin1::RESTART,
        &[&g20v1_restart_values(
            COUNTERS_IN_MIN_FRAGMENT,
            COUNTERS_IN_MIN_FRAGMENT,
        )],
    ));
    harness.confirm_solicited(1, 0..0, empty_buffer_state());

    // no events, so no confirm
    harness.expect_response(&response(
        FIN | 2,
        iin1::RESTART,
        &[
            &g20v1_restart_values(2 * COUNTERS_IN_MIN_FRAGMENT, 6),
            &encode_string(var::DEVICE_SERIAL_NUMBER, "S"),
        ],
    ));
}

// ---------- events with relative times ----------

/// a g51 CTO with the 48-bit time
fn cto(variation: u8, time: u64) -> Vec<u8> {
    let mut bytes = vec![0x33, variation, 0x07, 0x01];
    bytes.extend_from_slice(&time.to_le_bytes()[..6]);
    bytes
}

/// a variation 3 header of events with relative times, as (index, flags, time after the CTO)
fn relative_time_events(group: u8, events: &[(u16, u8, u16)]) -> Vec<u8> {
    let mut bytes = vec![group, 0x03, 0x28];
    bytes.extend(u16::try_from(events.len()).unwrap().to_le_bytes());
    for &(index, flags, time) in events {
        bytes.extend(index.to_le_bytes());
        bytes.push(flags);
        bytes.extend(time.to_le_bytes());
    }
    bytes
}

/// a variation 2 header of events with absolute times, as (index, flags, time)
fn absolute_time_events(group: u8, events: &[(u16, u8, u64)]) -> Vec<u8> {
    let mut bytes = vec![group, 0x02, 0x28];
    bytes.extend(u16::try_from(events.len()).unwrap().to_le_bytes());
    for &(index, flags, time) in events {
        bytes.extend(index.to_le_bytes());
        bytes.push(flags);
        bytes.extend_from_slice(&time.to_le_bytes()[..6]);
    }
    bytes
}

/// a response header, a g51v2 CTO and a g2v3 header leave room for this many 5-byte events in a
/// minimum fragment
const RELATIVE_EVENTS_IN_MIN_FRAGMENT: u16 = 46;
const UNSYNCHRONIZED_START: u64 = 1000;

#[test]
fn unsynchronized_g2v2_events_continue_after_a_new_cto_in_the_next_fragment() {
    let count = RELATIVE_EVENTS_IN_MIN_FRAGMENT;
    let mut outstation = outstation_with_buffer(<BufferSize>::MIN);
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        for index in 0..count + 2 {
            db.add(
                index,
                Some(EventClass::Class1),
                BinaryInputConfig {
                    s_var: StaticBinaryInputVariation::Group1Var2,
                    e_var: EventBinaryInputVariation::Group2Var2,
                },
            );
            db.update(
                index,
                &BinaryInput::new(
                    true,
                    Flags::ONLINE,
                    Time::unsynchronized(UNSYNCHRONIZED_START + u64::from(index)),
                ),
                UpdateOptions::default(),
            );
        }
    });

    harness.send_and_process(&read(&[header::CLASS_1]));
    let events: Vec<_> = (0..count).map(|i| (i, BINARY_TRUE, i)).collect();
    let first = response(
        FIR_CON,
        iin1::RESTART | iin1::CLASS_1,
        &[
            &cto(2, UNSYNCHRONIZED_START),
            &relative_time_events(2, &events),
        ],
    );
    assert_eq!(first.len(), <BufferSize>::MIN);
    expect_first_and_confirm(&mut harness, &first, 0..count.into(), class_1_binaries(2));

    harness.expect_response(&response(
        FIN_CON | 1,
        iin1::RESTART,
        &[
            &cto(2, UNSYNCHRONIZED_START + u64::from(count)),
            &relative_time_events(2, &[(count, BINARY_TRUE, 0), (count + 1, BINARY_TRUE, 1)]),
        ],
    ));
    let next = u64::from(count);
    harness.confirm_solicited(1, next..next + 2, empty_buffer_state());
}

/// double-bit flags: ONLINE and state determined on
const DOUBLE_BIT_ON: u8 = 0x81;
/// synchronized g4v2 events in the first fragment
const ABSOLUTE_EVENTS_BEFORE_CTO: u16 = 25;
/// a response header and a g4v2 header with `ABSOLUTE_EVENTS_BEFORE_CTO` events leave 19 bytes,
/// enough for a g51v2 CTO and a g4v3 header but one byte short of the first g4v3 event as well
const CTO_EVENT_ONE_BYTE_SHORT: usize = 4 + 5 + 9 * 25 + 10 + 5 + 5 - 1;
const SYNCHRONIZED_START: u64 = 2000;

#[test]
fn unsynchronized_g4v2_event_whose_cto_does_not_fit_starts_the_next_fragment() {
    let absolute = ABSOLUTE_EVENTS_BEFORE_CTO;
    let times: Vec<Time> = (0..absolute)
        .map(|i| Time::synchronized(SYNCHRONIZED_START + u64::from(i)))
        .chain([
            Time::unsynchronized(UNSYNCHRONIZED_START),
            Time::unsynchronized(UNSYNCHRONIZED_START + 1),
            Time::synchronized(SYNCHRONIZED_START + 100),
        ])
        .collect();
    let mut outstation = outstation_with_buffer(CTO_EVENT_ONE_BYTE_SHORT);
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        for (index, time) in (0..).zip(times.iter().copied()) {
            db.add(
                index,
                Some(EventClass::Class1),
                DoubleBitBinaryInputConfig {
                    s_var: StaticDoubleBitBinaryInputVariation::Group3Var2,
                    e_var: EventDoubleBitBinaryInputVariation::Group4Var2,
                },
            );
            db.update(
                index,
                &DoubleBitBinaryInput::new(DoubleBit::DeterminedOn, Flags::ONLINE, time),
                UpdateOptions::default(),
            );
        }
    });

    harness.send_and_process(&read(&[header::CLASS_1]));
    let events: Vec<_> = (0..absolute)
        .map(|i| (i, DOUBLE_BIT_ON, SYNCHRONIZED_START + u64::from(i)))
        .collect();
    let first = response(
        FIR_CON,
        iin1::RESTART | iin1::CLASS_1,
        &[&absolute_time_events(4, &events)],
    );
    assert_eq!(first.len(), CTO_EVENT_ONE_BYTE_SHORT - 19);
    expect_first_and_confirm(
        &mut harness,
        &first,
        0..absolute.into(),
        buffer_state(3, EventClass::Class1, PointType::DoubleBitBinaryInput),
    );

    harness.expect_response(&response(
        FIN_CON | 1,
        iin1::RESTART,
        &[
            &cto(2, UNSYNCHRONIZED_START),
            &relative_time_events(
                4,
                &[
                    (absolute, DOUBLE_BIT_ON, 0),
                    (absolute + 1, DOUBLE_BIT_ON, 1),
                ],
            ),
            &absolute_time_events(
                4,
                &[(absolute + 2, DOUBLE_BIT_ON, SYNCHRONIZED_START + 100)],
            ),
        ],
    ));
    let next = u64::from(absolute);
    harness.confirm_solicited(1, next..next + 3, empty_buffer_state());
}

// ---------- unsolicited responses ----------

/// an outstation configured for unsolicited responses in fragments of `size`, which
/// [`TestOutstation::begin_unsolicited`] enables for every class
fn unsolicited_outstation(size: usize) -> TestOutstation {
    let mut config = get_default_unsolicited_config();
    config.unsolicited_buffer_size = BufferSize::saturating(size);
    TestOutstation::with_database(
        config,
        DatabaseConfig::new(EventBufferConfig::all_classes(100)),
    )
}

#[test]
fn unsolicited_events_that_exactly_fill_a_fragment_are_sent_in_one() {
    let count = EVENTS_IN_MIN_FRAGMENT;
    let mut outstation = unsolicited_outstation(exact_fragment_for_events(count));
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| add_binaries(db, count, count));

    let expected = unsolicited(1, iin1::RESTART, &g2v1_events(0..count));
    assert_eq!(expected.len(), <BufferSize>::MIN);
    harness.expect_response(&expected);
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    harness.confirm_unsolicited(1, 0..count.into(), empty_buffer_state());
}

#[test]
fn unsolicited_event_one_byte_past_a_fragment_is_sent_in_the_next_series() {
    let count = EVENTS_IN_MIN_FRAGMENT + 1;
    let mut outstation = unsolicited_outstation(exact_fragment_for_events(count) - 1);
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| add_binaries(db, count, count));

    harness.expect_response(&unsolicited(
        1,
        iin1::RESTART | iin1::CLASS_1,
        &g2v1_events(0..count - 1),
    ));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    harness.confirm_unsolicited(1, 0..u64::from(count - 1), class_1_binaries(1));

    harness.expect_response(&unsolicited(
        2,
        iin1::RESTART,
        &g2v1_events(count - 1..count),
    ));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(2)]);
    harness.confirm_unsolicited(2, u64::from(count - 1)..count.into(), empty_buffer_state());
}
