// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! READs of the outstation's internal indications (g80v1) and time (g50v1): each header is a
//! static selection, answered after the events in request order with the static data, with the
//! values the READ had when it was selected, whole in one fragment, and the time asked of the
//! application only when a READ names it

use core::time::Duration;

use crate::app::measurement::OctetString;
use crate::app::{BufferSize, FunctionCode, Timestamp};
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::database::*;
use crate::outstation::tests::harness::*;
use crate::outstation::traits::{ApplicationIin, BroadcastAction};
use crate::outstation::FreezeType;
use crate::outstation::PointIndices;
use crate::util::test_support::named_case;

/// the time the application reports, and its six bytes on the wire
const TIME: u64 = 0x0102_0304_0506;
const TIME_BYTES: [u8; 6] = [0x06, 0x05, 0x04, 0x03, 0x02, 0x01];

/// g80v1 with a 1-byte start and stop
fn read_iin(start: u8, stop: u8) -> Vec<u8> {
    vec![80, 1, 0x00, start, stop]
}

/// g50v1 with a 1-byte count of 1
const READ_TIME: &[u8] = &[50, 1, 0x07, 1];

/// the g80v1 object of `start` to `stop` with a 2-byte start and stop, and its packed bits
fn iin_object(start: u16, stop: u16, bits: &[u8]) -> Vec<u8> {
    let mut bytes = vec![80, 1, 0x01];
    bytes.extend(start.to_le_bytes());
    bytes.extend(stop.to_le_bytes());
    bytes.extend_from_slice(bits);
    bytes
}

/// the g50v1 object of [`TIME`] with a 1-byte count of 1
fn time_object() -> Vec<u8> {
    [READ_TIME, &TIME_BYTES].concat()
}

/// a READ of `headers` with sequence `seq`
fn read_with_seq(seq: u8, headers: &[&[u8]]) -> Vec<u8> {
    app_request(FunctionCode::Read, seq, headers)
}

/// The bits of the range asked for, from its start, in one or two bytes, as qualifier 01 whatever
/// the request used: catches an object in the request's qualifier, a range whose stop is exclusive
/// or whose start isn't shifted out, a 2-byte object for 8 bits or fewer, and IIN2 lost or in the
/// wrong byte
#[test]
fn a_read_of_the_iin_reports_the_bits_of_its_range() {
    let mut outstation = TestOutstation::with_application(get_default_config(), |data| {
        data.application_iin = ApplicationIin {
            need_time: true,
            local_control: false,
            device_trouble: true,
            config_corrupt: true,
        };
    });
    let mut harness = outstation.begin();
    let iin1 = iin1::RESTART | iin1::NEED_TIME | iin1::DEVICE_TROUBLE;
    let iin2 = iin2::CONFIG_CORRUPT;

    // (case, header, the object)
    let cases: [(&str, Vec<u8>, Vec<u8>); 6] = [
        (
            "0 to 15, 1-byte range",
            read_iin(0, 15),
            iin_object(0, 15, &[iin1, iin2]),
        ),
        (
            "0 to 15, 2-byte range",
            vec![80, 1, 0x01, 0, 0, 15, 0],
            iin_object(0, 15, &[iin1, iin2]),
        ),
        ("IIN1, 0 to 7", read_iin(0, 7), iin_object(0, 7, &[iin1])),
        ("IIN2, 8 to 15", read_iin(8, 15), iin_object(8, 15, &[iin2])),
        // IIN2.5, bit 13, is set and outside the range
        (
            "4 to 12, across the bytes",
            read_iin(4, 12),
            iin_object(4, 12, &[iin1 >> 4, 0]),
        ),
        ("IIN2.5 alone", read_iin(13, 13), iin_object(13, 13, &[1])),
    ];

    for (case, header, object) in cases {
        named_case(case, || {
            harness.test_request_response(
                &read(&[&header]),
                &with_objects(solicited(0, false, iin1, iin2), &object),
            );
        });
    }
}

/// After the events, in request order with the static data, each header its own object, with the
/// class bit of the events it reads, which are no longer unwritten when the response header is
/// built: catches the objects written in a queue of their own, before or after the static data,
/// repeats merged, and an object that copies the response header
#[test]
fn the_iin_is_answered_after_the_events_in_request_order_with_the_static_data() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| add_binaries(db, 1, 1));

    let iin = read_iin(0, 7);
    let objects = [
        g2v1_events(0..1),
        iin_object(0, 7, &[iin1::RESTART | iin1::CLASS_1]),
        g1v2_values(0, &[0x81]),
        iin_object(0, 7, &[iin1::RESTART | iin1::CLASS_1]),
    ]
    .concat();
    harness.test_request_response(
        &read(&[&iin, &g1v2(0, 0), header::CLASS_1, &iin]),
        &with_objects(solicited(0, true, iin1::RESTART, 0), &objects),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
}

/// A header past the 16 bits, or a time with a count other than 1, gets IIN2.2 and the rest of the
/// READ is answered, while the last bit and a count of 1 are answered, and only a READ that names
/// the time with a count of 1 asks the application for it: catches the bounds off by one either
/// way, a header that fails the whole READ, and the application asked for a header it can't answer
#[test]
fn a_bad_iin_range_or_time_count_sets_parameter_error_and_the_rest_is_answered() {
    let mut outstation = TestOutstation::with_application(get_default_config(), |data| {
        data.current_time = Some(Timestamp::new(TIME));
    });
    let mut harness = outstation.begin();
    harness.transaction(|db| add_binaries(db, 1, 0));
    let binary = g1v2_values(0, &[RESTART_FLAG]);

    // (case, header, its object, IIN2, and whether it asks the application for the time)
    let cases = [
        (
            "g80v1, the last bit",
            read_iin(15, 15),
            iin_object(15, 15, &[0]),
            0,
            false,
        ),
        (
            "g80v1, one past the last bit",
            read_iin(15, 16),
            vec![],
            iin2::PARAMETER_ERROR,
            false,
        ),
        (
            "g80v1, 2-byte range past the last bit",
            vec![80, 1, 0x01, 0, 0, 0, 1],
            vec![],
            iin2::PARAMETER_ERROR,
            false,
        ),
        (
            "g80v1, all objects",
            vec![80, 1, 0x06],
            vec![],
            iin2::PARAMETER_ERROR,
            false,
        ),
        (
            "g50v1, count of 1",
            READ_TIME.to_vec(),
            time_object(),
            0,
            true,
        ),
        (
            "g50v1, count of 0",
            vec![50, 1, 0x07, 0],
            vec![],
            iin2::PARAMETER_ERROR,
            false,
        ),
        (
            "g50v1, count of 2",
            vec![50, 1, 0x07, 2],
            vec![],
            iin2::PARAMETER_ERROR,
            false,
        ),
        (
            "g50v1, 2-byte count of 2",
            vec![50, 1, 0x08, 2, 0],
            vec![],
            iin2::PARAMETER_ERROR,
            false,
        ),
    ];

    for (case, header, object, iin2, asks_time) in cases {
        named_case(case, || {
            harness.test_request_response(
                &read(&[&header, &g1v2(0, 0)]),
                &with_objects(
                    solicited(0, false, iin1::RESTART, iin2),
                    &[object, binary.clone()].concat(),
                ),
            );
            if asks_time {
                harness.check_events(&[Event::CurrentTime]);
            }
            harness.check_no_events();
        });
    }
}

/// The time the application reports, in qualifier 07 whatever the request's count width: catches
/// the time taken from elsewhere, or written in the request's qualifier
#[test]
fn a_read_of_the_time_reports_the_application_time() {
    let mut outstation = TestOutstation::with_application(get_default_config(), |data| {
        data.current_time = Some(Timestamp::new(TIME));
    });
    let mut harness = outstation.begin();

    for (case, header) in [
        ("1-byte count", READ_TIME),
        ("2-byte count", &[50, 1, 0x08, 1, 0]),
    ] {
        named_case(case, || {
            harness.test_request_response(
                &read(&[header]),
                &with_objects(empty_response(0, 0), &time_object()),
            );
            harness.check_events(&[Event::CurrentTime]);
        });
    }
}

/// Without a clock, a READ of the time gets IIN2.1 and the classes after it are answered: catches
/// an object written without a time, the error dropped, and a READ that stops at the header
#[test]
fn without_a_clock_a_read_of_the_time_sets_object_unknown_and_the_rest_is_answered() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(add_binary_event);

    harness.test_request_response(
        &read(&[READ_TIME, header::CLASS_1, header::CLASS_2]),
        &g2v1_response(0, iin1::RESTART, iin2::OBJECT_UNKNOWN, 0..1),
    );
    harness.check_events(&[Event::CurrentTime, Event::EnterSolicitedConfirmWait(0)]);
}

/// A READ that doesn't name the time, answered at once or deferred, doesn't ask the application
/// for it: catches the time asked for on every READ, which in the bindings is a call into the
/// application's language
#[test]
fn a_read_without_the_time_does_not_ask_for_it() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();

    harness.test_request_response(
        &read(&[&read_iin(7, 7), header::CLASS_0]),
        &with_objects(empty_response(0, 0), &iin_object(7, 7, &[1])),
    );
    harness.check_no_events();

    // deferred by the unsolicited confirm wait, then answered when it times out
    harness.send_unsolicited_event();
    harness.send_and_process(&read_with_seq(1, &[&read_iin(7, 7)]));
    harness.expect_nothing_sent();
    harness.advance_to_next_deadline();
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);
    harness.expect_response(&with_objects(
        solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
        &iin_object(7, 7, &[1]),
    ));
}

/// A READ deferred by the unsolicited confirm wait reports the time and the application's IIN
/// when it's answered, not when it arrived, and asks for the time once, then: catches the values
/// taken when the READ was deferred
#[test]
fn a_deferred_read_reports_the_values_when_it_is_answered() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();
    let data = harness.application_data_of(10);
    data.lock().unwrap().current_time = Some(Timestamp::new(0));
    harness.send_unsolicited_event();

    harness.send_and_process(&read(&[READ_TIME, &read_iin(0, 7)]));
    harness.expect_nothing_sent();
    {
        let mut data = data.lock().unwrap();
        data.current_time = Some(Timestamp::new(TIME));
        data.application_iin.need_time = true;
    }

    harness.advance_to_next_deadline();
    harness.check_events(&[
        Event::UnsolicitedConfirmTimeout(1, false),
        Event::CurrentTime,
    ]);
    let iin1 = iin1::RESTART | iin1::NEED_TIME | iin1::CLASS_1;
    let objects = [time_object(), iin_object(0, 7, &[iin1])].concat();
    harness.expect_response(&with_objects(solicited(0, false, iin1, 0), &objects));
}

/// an outstation whose solicited fragments are the smallest, 249 bytes, which leave 245 for objects
fn smallest_fragments() -> TestOutstation {
    let mut config = get_default_config();
    config.solicited_buffer_size = BufferSize::min();
    TestOutstation::new(config)
}

/// An object that doesn't fit goes whole in the next fragment, with the values of the selection
/// even when the application's change by then: catches a partial object, an object dropped or
/// written twice, and an object of a later fragment that reports the values it's written with
#[test]
fn an_object_that_does_not_fit_goes_whole_in_the_next_fragment_with_the_selected_values() {
    // binary inputs in g1v2, 7 header bytes and one byte each, leave 8 bytes of the 245, one
    // short of the 9-byte g80v1 object, or 18, which leave 9 after it, one short of the 10-byte
    // g50v1 object
    let iin = iin_object(0, 15, &[iin1::RESTART, 0]);
    let time = time_object();
    // (case, binary inputs, what follows them in the first fragment, the object that doesn't fit,
    // and the second fragment's objects)
    let cases = [
        (
            "the IIN, one byte short",
            230,
            vec![],
            &iin,
            [&iin[..], &time].concat(),
        ),
        (
            "the time, one byte short",
            220,
            iin.clone(),
            &time,
            time.clone(),
        ),
    ];

    for (case, binaries, rest_of_first, short, second) in cases {
        named_case(case, || {
            let mut outstation = smallest_fragments();
            let mut harness = outstation.begin();
            let data = harness.application_data_of(10);
            data.lock().unwrap().current_time = Some(Timestamp::new(TIME));
            harness.transaction(|db| add_binaries(db, binaries, 0));

            harness.send_and_process(&read(&[
                &g1v2(0, binaries - 1),
                &read_iin(0, 15),
                READ_TIME,
            ]));
            let values = vec![RESTART_FLAG; binaries.into()];
            let first = with_objects(
                response_header(FIR_CON, iin1::RESTART, 0),
                &[g1v2_values(0, &values), rest_of_first].concat(),
            );
            assert_eq!(first.len() + short.len(), <BufferSize>::MIN + 1);
            harness.expect_response(&first);
            harness.check_events(&[Event::CurrentTime, Event::EnterSolicitedConfirmWait(0)]);

            {
                let mut data = data.lock().unwrap();
                data.current_time = Some(Timestamp::new(0));
                data.application_iin.need_time = true;
            }
            harness.confirm_solicited(0, 0..0, empty_buffer_state());
            harness.expect_response(&with_objects(
                response_header(FIN | 1, iin1::RESTART | iin1::NEED_TIME, 0),
                &second,
            ));
        });
    }
}

/// The overflow is in the object and still in the response header, which reports it once: catches
/// the object reporting the overflow, which ends an overflow that no full class sustains before
/// the header can carry it, and an object without it
#[test]
fn the_iin_object_shows_the_overflow_that_the_response_header_reports() {
    let mut config = get_default_unsolicited_config();
    config.unsolicited_buffer_size = BufferSize::min();
    let mut outstation = TestOutstation::with_database(
        without_keep_alive(config),
        DatabaseConfig::new(EventBufferConfig::all_classes(5).max_class_1(1)),
    );
    let mut harness = outstation.begin_unsolicited();
    harness.transaction(|db| {
        add_binary_event(db);
        // evicts the binary input event, which overflows class 1
        db.add(0, Some(EventClass::Class1), OctetStringConfig::default());
        db.update(
            0,
            &OctetString::new(&[0; 255]).unwrap(),
            UpdateOptions::default(),
        );
    });
    // the unsolicited build drops the octet string event, which no fragment can carry, and sends
    // nothing, leaving class 1 with room and the overflow unreported
    harness.expect_silence_for(Duration::from_secs(10));

    let iin2 = read_iin(8, 15);
    harness.test_request_response(
        &read_with_seq(1, &[&iin2]),
        &with_objects(
            empty_response(1, iin2::EVENT_BUFFER_OVERFLOW),
            &iin_object(8, 15, &[iin2::EVENT_BUFFER_OVERFLOW]),
        ),
    );
    harness.test_request_response(
        &read_with_seq(2, &[&iin2]),
        &with_objects(empty_response(2, 0), &iin_object(8, 15, &[0])),
    );
}

/// The IIN1.0 of a broadcast is in the object and still in the response header, which ends it:
/// catches the object ending it before the header can carry it, and an object without it
#[test]
fn the_iin_object_shows_the_broadcast_that_the_response_header_reports() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.send_broadcast(
        BroadcastConfirmMode::NotRequired,
        &[0xC0, 0x08, 20, 0, 0x06],
    );
    harness.check_events(&[
        Event::Freeze(PointIndices::All, FreezeType::ImmediateFreeze),
        Event::BroadcastReceived(
            FunctionCode::ImmediateFreezeNoResponse,
            BroadcastAction::Processed,
        ),
    ]);

    let with_broadcast = iin1::RESTART | iin1::BROADCAST;
    harness.test_request_response(
        &read_with_seq(1, &[&read_iin(0, 7)]),
        &with_objects(
            solicited(1, false, with_broadcast, 0),
            &iin_object(0, 7, &[with_broadcast]),
        ),
    );
    harness.test_request_response(
        &read_with_seq(2, &[&read_iin(0, 7)]),
        &with_objects(empty_response(2, 0), &iin_object(0, 7, &[iin1::RESTART])),
    );
}

/// Each header takes one of the READ's selections: the 64 of the default limit are answered, and
/// a 65th gets IIN2.2: catches the objects left out of the limit, and the limit off by one
#[test]
fn iin_headers_count_against_the_selection_limit() {
    let max = usize::from(DatabaseConfig::DEFAULT_MAX_READ_SELECTION);
    for (case, headers, iin2) in [
        ("at the limit", max, 0),
        ("one past it", max + 1, iin2::PARAMETER_ERROR),
    ] {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            let header = read_iin(0, 7);
            let request = read(&vec![&header[..]; headers]);
            let objects = iin_object(0, 7, &[iin1::RESTART]).repeat(max);
            harness
                .test_request_response(&request, &with_objects(empty_response(0, iin2), &objects));
        });
    }
}
