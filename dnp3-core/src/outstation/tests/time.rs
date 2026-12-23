// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Time synchronization: DELAY_MEASURE and a WRITE of the absolute time (the non-LAN procedure),
//! and RECORD_CURRENT_TIME and a WRITE of the last recorded time (the LAN procedure)

use core::time::Duration;

use crate::app::Timestamp;
use crate::outstation::tests::harness::*;
use crate::outstation::RequestError;
use crate::util::test_support::named_case;

/// a WRITE of g50 with `variation`, the qualifier and count `count`, and `objects` objects of
/// `time`
fn write_time(seq: u8, variation: u8, count: &[u8], objects: usize, time: u64) -> Vec<u8> {
    let mut bytes = vec![0xC0 | seq, 0x02, 50, variation];
    bytes.extend_from_slice(count);
    for _ in 0..objects {
        bytes.extend_from_slice(&time.to_le_bytes()[..6]);
    }
    bytes
}

/// WRITE of `count` g50v1 (absolute time) objects, each `time`, with a 1-byte count
fn write_absolute_time(seq: u8, count: u8, time: u64) -> Vec<u8> {
    write_time(seq, 1, &[0x07, count], count.into(), time)
}

/// WRITE of `count` g50v3 (last recorded time) objects, each `time`, with a 1-byte count
fn write_last_recorded_time(seq: u8, count: u8, time: u64) -> Vec<u8> {
    write_time(seq, 3, &[0x07, count], count.into(), time)
}

const RECORDED_TIME: u64 = 1_000_000;

/// RECORD_CURRENT_TIME with sequence `seq`, then wait `delay`
fn record_and_wait(harness: &mut CoreHarness, seq: u8, delay: Duration) {
    harness.test_request_response(&record_current_time(seq), &empty_response(seq, 0));
    harness.advance(delay);
}

/// DELAY_MEASURE reports the application's processing delay, little-endian, and the WRITE of the
/// absolute time reaches the application
#[test]
fn non_lan_procedure_reports_the_processing_delay_and_writes_the_absolute_time() {
    const TIME: u64 = 1_614_271_096_000;
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.application_data.lock().unwrap().processing_delay = 0xCAFE;

    harness.test_request_response(
        &delay_measure(0),
        &with_objects(empty_response(0, 0), &g52v2(0xCAFE)),
    );
    harness.test_request_response(&write_absolute_time(1, 1, TIME), &empty_response(1, 0));

    harness.check_events(&[Event::WriteAbsoluteTime(Timestamp::new(TIME))]);
}

/// The time written is the recorded time plus the time elapsed since RECORD_CURRENT_TIME, with a
/// 1-byte or 2-byte count, and not the processing delay DELAY_MEASURE reports
#[test]
fn lan_procedure_adds_the_time_elapsed_since_record_current_time() {
    // (case, the WRITE, the time elapsed before it, the processing delay and the time written)
    let cases = [
        (
            "1-byte count, 1,234 ms later",
            write_last_recorded_time(1, 1, RECORDED_TIME),
            Duration::from_millis(1234),
            0,
            1_001_234,
        ),
        (
            "2-byte count, at once, with a processing delay",
            write_time(1, 3, &[0x08, 1, 0], 1, RECORDED_TIME),
            Duration::ZERO,
            0xCAFE,
            RECORDED_TIME,
        ),
    ];

    for (case, write, elapsed, processing_delay, written) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.application_data.lock().unwrap().processing_delay = processing_delay;

            record_and_wait(&mut harness, 0, elapsed);
            harness.test_request_response(&write, &empty_response(1, 0));

            harness.check_events(&[Event::WriteAbsoluteTime(Timestamp::new(written))]);
        });
    }
}

#[test]
fn last_recorded_time_is_used_once() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    record_and_wait(&mut harness, 0, Duration::from_millis(10));
    harness.test_request_response(
        &write_last_recorded_time(1, 1, RECORDED_TIME),
        &empty_response(1, 0),
    );
    harness.check_events(&[Event::WriteAbsoluteTime(Timestamp::new(1_000_010))]);

    // a second g50v3, with a new sequence number and time, needs a new RECORD_CURRENT_TIME
    harness.test_request_response(
        &write_last_recorded_time(2, 1, 2 * RECORDED_TIME),
        &empty_response(2, iin2::PARAMETER_ERROR),
    );
}

// catches a recorded time that outlives its session, or that only another master's address clears
#[test]
fn last_recorded_time_ends_with_its_session() {
    let mut outstation = TestOutstation::new(get_default_config());
    record_and_wait(&mut outstation.begin(), 0, Duration::from_millis(10));

    let mut harness = outstation.begin();
    harness.test_request_response(
        &write_last_recorded_time(1, 1, RECORDED_TIME),
        &empty_response(1, iin2::PARAMETER_ERROR),
    );
    harness.check_no_events();
}

#[test]
fn write_of_last_recorded_time_without_record_current_time_sets_parameter_error() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    harness.test_request_response(
        &write_last_recorded_time(0, 1, RECORDED_TIME),
        &empty_response(0, iin2::PARAMETER_ERROR),
    );
}

#[test]
fn writes_of_time_with_a_count_other_than_one_set_parameter_error() {
    for count in [0, 2] {
        named_case(format!("count {count}"), || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();

            harness.test_request_response(
                &write_absolute_time(0, count, RECORDED_TIME),
                &empty_response(0, iin2::PARAMETER_ERROR),
            );

            // with a recorded time, so the count is the only problem
            record_and_wait(&mut harness, 1, Duration::from_millis(10));
            harness.test_request_response(
                &write_last_recorded_time(2, count, RECORDED_TIME),
                &empty_response(2, iin2::PARAMETER_ERROR),
            );
        });
    }
}

#[test]
fn lan_procedure_accepts_the_largest_time_and_rejects_one_past_it() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    // 1234 ms after the largest 48-bit time less 1234 ms is the largest time
    record_and_wait(&mut harness, 0, Duration::from_millis(1234));
    harness.test_request_response(
        &write_last_recorded_time(1, 1, Timestamp::MAX_VALUE - 1234),
        &empty_response(1, 0),
    );
    harness.check_events(&[Event::WriteAbsoluteTime(Timestamp::max())]);

    // one more millisecond overflows the 48-bit time
    record_and_wait(&mut harness, 2, Duration::from_millis(1234));
    harness.test_request_response(
        &write_last_recorded_time(3, 1, Timestamp::MAX_VALUE - 1233),
        &empty_response(3, iin2::PARAMETER_ERROR),
    );
}

#[test]
fn lan_procedure_reports_the_error_of_the_application() {
    let cases = [
        (RequestError::ParameterError, iin2::PARAMETER_ERROR),
        (RequestError::NotSupported, iin2::OBJECT_UNKNOWN),
    ];

    for (err, iin2) in cases {
        named_case(format!("{err:?}"), || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.application_data.lock().unwrap().request_error = Some(err);

            record_and_wait(&mut harness, 0, Duration::from_millis(10));
            harness.test_request_response(
                &write_last_recorded_time(1, 1, RECORDED_TIME),
                &empty_response(1, iin2),
            );
        });
    }
}
