// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Reads whose responses carry IIN2.0, IIN2.1 or IIN2.2: a well-formed response is processed, and
//! the read succeeds if it delivered data. A malformed response fails the read without delivering
//! anything.

use std::time::Duration;

use crate::app::measurement::AnalogInputDeadBand;
use crate::app::parse::header_identity_tests::DATALESS_COUNT_VARIATIONS;
use crate::app::{
    ControlField, FunctionCode, Iin, Iin1, Iin2, ObjectParseError, QualifierCode, Sequence,
    Variation,
};
use crate::link::LinkErrorMode;
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorKind;
use crate::master::session::core_harness::{create_association, MasterHarness};
use crate::master::test_fixtures::Slot;
use crate::master::test_objects::{RELATIVE_TIME_EVENT, SYNCHRONIZED_CTO, TRUNCATED_ANALOG_EVENT};
use crate::master::tests::harness::link::{fragment, master_config, LinkHarness, OUTSTATION};
use crate::master::tests::harness::requests::{
    analog_event, class_0, class_0_request, empty_response, response, solicited_confirm,
    unsol_confirm, unsol_null_custom_iin,
};
use crate::master::tests::harness::{AssocInfoEvent, ReadEvent, TestApp};
use crate::master::{ReadType, TaskError, TaskType};
use crate::util::test_support::{named_case, watchdog};

/// A response fragment with one analog input event with this value, if any
fn fragment_with(control: ControlField, iin2: Iin2, data: Option<i16>) -> Vec<u8> {
    let objects = data.map_or(Vec::new(), |value| analog_event(0x00, value).to_vec());
    response(control, Iin::new(Iin1::default(), iin2), &objects)
}

fn read_response(seq: Sequence, fin: bool, con: bool, iin2: Iin2, data: Option<i16>) -> Vec<u8> {
    fragment_with(ControlField::response(seq, true, fin, con), iin2, data)
}

/// The last fragment of a response, after its first
fn continued_response(seq: Sequence, con: bool, data: Option<i16>) -> Vec<u8> {
    fragment_with(
        ControlField::response(seq, false, true, con),
        Iin2::default(),
        data,
    )
}

/// The response sequence after `seq`
fn after(seq: Sequence) -> Sequence {
    Sequence::new(seq.next())
}

/// What a read whose response has IIN2.1 and no data fails with
fn rejected_by_object_unknown() -> TaskError {
    let iin = Iin::new(Iin1::default(), Iin2::OBJECT_UNKNOWN);
    TaskErrorKind::RejectedByIin2(iin).into()
}

/// A master that ran the default startup procedure, and the sequence of its next request
fn started() -> (MasterHarness, Sequence) {
    let mut harness = create_association(AssociationConfig::default());
    let mut seq = Sequence::default();
    harness.startup_procedure(&mut seq);
    (harness, seq)
}

/// A class 0 read from a started master, sent and waiting for its response, with the read callbacks
/// of the startup already examined; returns the read and the sequence of its response
fn start_read() -> (MasterHarness, Slot<Result<(), TaskError>>, Sequence) {
    let (mut harness, seq) = started();
    harness.read_events.pop();
    let read = harness.read(class_0());
    harness.expect_write(&class_0_request(seq));
    (harness, read, seq)
}

// catches a read with IIN2 that fails though its response delivered data, or doesn't confirm it
#[test]
fn read_with_iin2_and_data_delivers_the_data_and_succeeds() {
    let (mut harness, read, seq) = start_read();

    harness.read_and_expect_write(
        &read_response(seq, true, true, Iin2::OBJECT_UNKNOWN, Some(42)),
        &solicited_confirm(seq),
    );

    assert_eq!(read.take(), Some(Ok(())));
    assert_eq!(harness.read_events.count(ReadEvent::AnalogInput), 1);
}

// catches a read with IIN2 that succeeds though its response delivered nothing, also when the
// response carries a header with no objects
#[test]
fn read_with_iin2_and_no_data_fails() {
    // the empty header still reaches the handler, which is called once for it
    let cases: [(&str, &[u8], usize); 2] = [
        ("no headers", &[], 0),
        ("a g32v2 header with a count of zero", &[32, 2, 0x17, 0], 1),
    ];
    for (name, objects, analog_headers) in cases {
        named_case(name, || {
            let (mut harness, read, seq) = start_read();

            let mut response = read_response(seq, true, false, Iin2::OBJECT_UNKNOWN, None);
            response.extend_from_slice(objects);
            harness.process_response(&response);

            assert_eq!(read.take(), Some(Err(rejected_by_object_unknown())));
            assert_eq!(
                harness.read_events.count(ReadEvent::AnalogInput),
                analog_headers
            );
        });
    }
}

/// A read of two fragments whose first has IIN2
struct Case {
    name: &'static str,
    /// the first fragment's IIN2
    iin2: Iin2,
    /// the analog input in the first fragment, if any
    first: Option<i16>,
    /// the analog input in the last fragment, if any
    last: Option<i16>,
    expected: Result<(), TaskError>,
    /// how many analog inputs the handler receives
    analog_inputs: usize,
}

// catches a multi-fragment read that stops at a first fragment with IIN2, forgets that fragment's
// IIN2 by the last, or fails though one of its fragments delivered data
#[test]
fn multi_fragment_read_with_iin2_in_the_first_fragment_reads_every_fragment() {
    let cases = [
        Case {
            name: "data in both fragments",
            iin2: Iin2::PARAMETER_ERROR,
            first: Some(1),
            last: Some(2),
            expected: Ok(()),
            analog_inputs: 2,
        },
        Case {
            name: "data only in the first",
            iin2: Iin2::PARAMETER_ERROR,
            first: Some(1),
            last: None,
            expected: Ok(()),
            analog_inputs: 1,
        },
        Case {
            name: "no data",
            iin2: Iin2::OBJECT_UNKNOWN,
            first: None,
            last: None,
            expected: Err(rejected_by_object_unknown()),
            analog_inputs: 0,
        },
    ];
    for case in cases {
        named_case(case.name, || {
            let (mut harness, read, first) = start_read();

            harness.read_and_expect_write(
                &read_response(first, false, true, case.iin2, case.first),
                &solicited_confirm(first),
            );
            harness.process_response(&continued_response(after(first), false, case.last));

            assert_eq!(read.take(), Some(case.expected));
            assert_eq!(
                harness.read_events.count(ReadEvent::AnalogInput),
                case.analog_inputs
            );
        });
    }
}

// catches a periodic poll whose response has IIN2 and no data that is reported as a success
#[test]
fn periodic_poll_with_iin2_and_no_data_fails() {
    let (mut harness, seq) = started();
    harness.assoc_events.pop();
    harness.add_poll(class_0(), Duration::from_secs(1));

    harness.advance(Duration::from_secs(1));
    harness.expect_write_at(Duration::from_secs(1), &class_0_request(seq));
    harness.process_response(&read_response(seq, true, false, Iin2::OBJECT_UNKNOWN, None));

    let err = rejected_by_object_unknown();
    assert_eq!(
        harness.assoc_events.pop(),
        [
            AssocInfoEvent::TaskStart(TaskType::PeriodicPoll, FunctionCode::Read, seq),
            AssocInfoEvent::TaskFailure(TaskType::PeriodicPoll, err),
        ]
    );
}

/// g2v1 with a count of 8 and its 8 bytes of object data, which also read as a g32v2 event
const COUNTED_EVENTS: &[u8] = &[
    0x02, 0x01, 0x07, 0x08, 0x20, 0x02, 0x17, 0x01, 0x00, 0x01, 0x07, 0x00,
];

/// Read a response that requests confirmation if `con` says so and carries `objects`, which the
/// master must reject with `expected` without confirming the response or delivering anything
fn expect_read_rejected(con: bool, objects: &[&[u8]], expected: TaskError) {
    let (mut harness, read, seq) = start_read();

    let mut response = read_response(seq, true, con, Iin2::default(), None);
    for x in objects {
        response.extend_from_slice(x);
    }
    harness.process_response(&response);

    assert_eq!(read.take(), Some(Err(expected)));
    assert_eq!(harness.read_events.pop(), []);
    harness.assert_no_events();
}

// catches a malformed response whose valid objects are delivered before its error is found, that
// is confirmed when it requests confirmation, or that fails the read with another error
#[test]
fn malformed_read_responses_fail_the_read_without_confirming_or_delivering_anything() {
    let analog = analog_event(0x00, 1);
    let cases: [(&str, bool, &[&[u8]], TaskError); 4] = [
        // catches counted objects accepted for a variation that needs indexes
        (
            "event objects with a count",
            false,
            &[COUNTED_EVENTS],
            ObjectParseError::InvalidQualifierForVariation(
                Variation::Group2Var1,
                QualifierCode::Count8,
            )
            .into(),
        ),
        // catches relative times taken from no CTO at all
        (
            "relative time without a CTO",
            true,
            &[RELATIVE_TIME_EVENT],
            TaskErrorKind::UnexpectedResponseHeaders.into(),
        ),
        // catches the measurements before the error delivered as soon as they're read
        (
            "valid measurements, then relative time without a CTO",
            true,
            &[&analog, RELATIVE_TIME_EVENT],
            TaskErrorKind::UnexpectedResponseHeaders.into(),
        ),
        // catches the missing CTO reported in place of the parse error that follows it
        (
            "relative time without a CTO, then a parse error",
            true,
            &[RELATIVE_TIME_EVENT, TRUNCATED_ANALOG_EVENT],
            ObjectParseError::InsufficientBytes.into(),
        ),
    ];
    for (name, con, objects, expected) in cases {
        named_case(name, || expect_read_rejected(con, objects, expected));
    }
}

// catches a count of objects that carry no data, such as class data, accepted in a response
#[test]
fn read_with_a_count_of_objects_that_carry_no_data_is_malformed() {
    for variation in DATALESS_COUNT_VARIATIONS {
        let (group, var) = variation.to_group_and_var();
        let counts: [(QualifierCode, &[u8]); 2] = [
            (QualifierCode::Count8, &[0x07, 0x01]),
            (QualifierCode::Count16, &[0x08, 0x01, 0x00]),
        ];
        for (qualifier, count) in counts {
            named_case(format!("{variation:?} {qualifier:?}"), || {
                let error = ObjectParseError::InvalidQualifierForVariation(variation, qualifier);
                expect_read_rejected(
                    false,
                    &[&analog_event(0x00, 7), &[group, var], count],
                    error.into(),
                );
            });
        }
    }
}

// catches a malformed unsolicited response whose objects are delivered, or that is confirmed
#[test]
fn unsolicited_response_with_counted_event_objects_delivers_nothing() {
    let (mut harness, _) = started();
    harness.read_events.pop();
    harness.assoc_events.pop();

    let mut response = unsol_null_custom_iin(Sequence::new(0), Iin::default());
    response.extend_from_slice(COUNTED_EVENTS);
    harness.process_response(&response);
    // a malformed unsolicited response isn't confirmed, so the next write confirms a valid one
    let next = Sequence::new(1);
    harness.read_and_expect_write(
        &unsol_null_custom_iin(next, Iin::default()),
        &unsol_confirm(next),
    );

    assert_eq!(
        harness.read_events.pop(),
        [
            ReadEvent::BeginFragment(ReadType::Unsolicited),
            ReadEvent::EndFragment(ReadType::Unsolicited),
        ]
    );
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::Unsolicited(false, next)]
    );
}

// catches relative times rejected when a CTO before them in the response gives their base
#[test]
fn read_with_relative_time_after_cto_succeeds() {
    let (mut harness, read, seq) = start_read();

    let mut response = read_response(seq, true, true, Iin2::default(), None);
    response.extend_from_slice(SYNCHRONIZED_CTO);
    response.extend_from_slice(RELATIVE_TIME_EVENT);
    harness.read_and_expect_write(&response, &solicited_confirm(seq));

    assert_eq!(read.take(), Some(Ok(())));
    assert_eq!(
        harness.read_events.pop(),
        [
            ReadEvent::BeginFragment(ReadType::SinglePoll),
            ReadEvent::BinaryInput,
            ReadEvent::EndFragment(ReadType::SinglePoll),
        ]
    );
}

// catches a CTO carried from one fragment of a response to the next, which would give the
// relative times of the second fragment a base
#[test]
fn multi_fragment_read_with_cto_only_in_the_first_fragment_fails() {
    let (mut harness, read, first) = start_read();

    let mut response = read_response(first, false, true, Iin2::default(), Some(1));
    response.extend_from_slice(SYNCHRONIZED_CTO);
    harness.read_and_expect_write(&response, &solicited_confirm(first));

    let mut response = continued_response(after(first), true, None);
    response.extend_from_slice(RELATIVE_TIME_EVENT);
    harness.process_response(&response);

    assert_eq!(
        read.take(),
        Some(Err(TaskErrorKind::UnexpectedResponseHeaders.into()))
    );
    // only the first fragment was delivered, and the second wasn't confirmed
    assert_eq!(
        harness.read_events.pop(),
        [
            ReadEvent::BeginFragment(ReadType::SinglePoll),
            ReadEvent::AnalogInput,
            ReadEvent::EndFragment(ReadType::SinglePoll),
        ]
    );
    harness.assert_no_events();
}

// catches g34v0 start-stop headers, which carry no objects, rejected or taken for deadbands, with
// either width of range
#[test]
fn read_with_g34v0_start_stop_headers_ignores_them_and_processes_the_rest() {
    // g34v0 over indices 0 to 1 with 1-byte and 2-byte start-stop
    let ignored: [&[u8]; 2] = [&[34, 0, 0x00, 0, 1], &[34, 0, 0x01, 0, 0, 1, 0]];

    for header in ignored {
        named_case(format!("{header:02X?}"), || {
            let (mut harness, read, seq) = start_read();

            let mut response = read_response(seq, true, true, Iin2::default(), None);
            response.extend_from_slice(header);
            // g34v1 with a 1-byte start-stop of index 3, a deadband of 0x1234
            response.extend_from_slice(&[34, 1, 0x00, 3, 3, 0x34, 0x12]);
            harness.read_and_expect_write(&response, &solicited_confirm(seq));

            assert_eq!(read.take(), Some(Ok(())));
            assert_eq!(
                harness.read_events.pop(),
                [
                    ReadEvent::BeginFragment(ReadType::SinglePoll),
                    ReadEvent::AnalogInputDeadBand(AnalogInputDeadBand::U16(0x1234), 3),
                    ReadEvent::EndFragment(ReadType::SinglePoll),
                ]
            );
        });
    }
}

// catches relative-time headers with no objects rejected for the lack of a CTO, with either
// width of count and prefix
#[test]
fn read_with_empty_relative_time_headers_without_cto_passes_them_to_the_handler() {
    let (mut harness, read, seq) = start_read();

    let mut response = read_response(seq, true, true, Iin2::default(), None);
    // g2v3 and g4v3 with a count of 0, with a one-byte then a two-byte count and prefix
    response.extend_from_slice(&[0x02, 0x03, 0x17, 0x00, 0x04, 0x03, 0x17, 0x00]);
    response.extend_from_slice(&[0x02, 0x03, 0x28, 0x00, 0x00, 0x04, 0x03, 0x28, 0x00, 0x00]);
    harness.read_and_expect_write(&response, &solicited_confirm(seq));

    assert_eq!(read.take(), Some(Ok(())));
    assert_eq!(
        harness.read_events.pop(),
        [
            ReadEvent::BeginFragment(ReadType::SinglePoll),
            ReadEvent::BinaryInput,
            ReadEvent::DoubleBitBinaryInput,
            ReadEvent::BinaryInput,
            ReadEvent::DoubleBitBinaryInput,
            ReadEvent::EndFragment(ReadType::SinglePoll),
        ]
    );
}

/// A response with a zero-length octet string, as g110v0 with indexes 0 to 0
fn zero_length_string_response(seq: Sequence) -> Vec<u8> {
    let control = ControlField::response(seq, true, true, false);
    response(control, Iin::default(), &[110, 0, 0x00, 0, 0])
}

/// Read class 0 through the association's handle, expecting its request as the master's fragment
/// number `seq`, with that transport and application sequence, and answering it with the response
/// `respond` gives for the sequence
async fn read_class_0<F: FnOnce(Sequence) -> Vec<u8>>(
    harness: &mut LinkHarness,
    seq: u8,
    respond: F,
) -> Result<(), TaskError> {
    let association = harness.association.clone();
    let read = tokio::spawn(async move { association.read(class_0()).await });
    let app_seq = Sequence::new(seq);
    harness.expect_request(seq, &class_0_request(app_seq)).await;
    harness.read(&fragment(OUTSTATION, &respond(app_seq))).await;
    read.await.unwrap()
}

// catches a master that parses as a process-wide setting or another master's says, not its own,
// or whose setting the first response it parses uses up. On the Tokio driver, which gives the
// transport the master's parse options
#[tokio::test(start_paused = true)]
async fn a_master_parses_zero_length_strings_only_if_its_config_says_to() {
    watchdog(async {
        for (parse, expected) in [
            (true, Ok(())),
            (
                false,
                Err(TaskErrorKind::MalformedResponse(ObjectParseError::ZeroLengthOctetData).into()),
            ),
        ] {
            let config = master_config().parse_zero_length_strings(parse);
            let mut harness =
                LinkHarness::create(config, LinkErrorMode::Discard, TestApp::new()).await;

            assert_eq!(read_class_0(&mut harness, 0, empty_response).await, Ok(()));
            let result = read_class_0(&mut harness, 1, zero_length_string_response).await;
            assert_eq!(result, expected, "{parse}");
        }
    })
    .await;
}
