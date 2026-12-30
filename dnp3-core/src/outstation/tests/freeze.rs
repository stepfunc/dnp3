// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The freeze functions: the indices, type and interval of each freeze callback, which functions
//! are answered, the IIN of a freeze that the request or the application rejects, and the work
//! budget of a freeze

use crate::app::FreezeInterval;
use crate::app::{FunctionCode, Timestamp};
use crate::outstation::tests::harness::header::ALL_COUNTERS;
use crate::outstation::tests::harness::*;
use crate::outstation::{FreezeType, PointIndices, RequestError};
use crate::util::test_support::named_case;

/// g20v0 (counters) with a 1-byte start and stop
const fn counters(start: u8, stop: u8) -> [u8; 5] {
    [20, 0, 0x00, start, stop]
}

/// g20v0 (counters) with a 2-byte start and stop, 256 to 272
const COUNTERS_256_TO_272: &[u8] = &[20, 0, 0x01, 0x00, 0x01, 0x10, 0x01];

/// g22v0 (counter events), which can't be frozen, all objects
const ALL_COUNTER_EVENTS: &[u8] = &[22, 0, 0x06];

const FREEZE_TIME: u64 = 0xFF;
const FREEZE_INTERVAL: u32 = 0xDDCC_BBAA;

/// the freeze type of a g50v2 of `FREEZE_TIME` and `FREEZE_INTERVAL`
const PERIODICALLY: FreezeType = FreezeType::FreezeAtTime(FreezeInterval::PeriodicallyFreeze(
    Timestamp::new(FREEZE_TIME),
    FREEZE_INTERVAL,
));

/// a g50v2 (time and interval) header with the count prefix `count` and `objects` objects of
/// `FREEZE_TIME` and `FREEZE_INTERVAL`
fn g50v2(count: &[u8], objects: usize) -> Vec<u8> {
    let mut bytes = vec![50, 2];
    bytes.extend_from_slice(count);
    for _ in 0..objects {
        bytes.extend_from_slice(&FREEZE_TIME.to_le_bytes()[..6]);
        bytes.extend(FREEZE_INTERVAL.to_le_bytes());
    }
    bytes
}

/// a g50v2 header with one object of `time` and `interval`, and the freeze type it schedules
fn schedule(time: u64, interval: u32) -> (Vec<u8>, FreezeType) {
    let mut header = vec![50, 2, 0x07, 1];
    header.extend_from_slice(&time.to_le_bytes()[..6]);
    header.extend(interval.to_le_bytes());
    let freeze = FreezeType::FreezeAtTime(FreezeInterval::PeriodicallyFreeze(
        Timestamp::new(time),
        interval,
    ));
    (header, freeze)
}

/// a request of `function` with sequence number 0 and the object headers
fn request(function: FunctionCode, headers: &[&[u8]]) -> Vec<u8> {
    app_request(function, 0, headers)
}

/// Each freeze function calls the application with the indices and freeze type of its request,
/// and those without a response send none
#[test]
fn freeze_functions_freeze_the_requested_counters() {
    use FunctionCode::*;

    let immediate = FreezeType::ImmediateFreeze;
    let and_clear = FreezeType::FreezeAndClear;
    let all = PointIndices::All;
    let zero_to_ten = PointIndices::Range(0, 10);
    let g50v2_one = g50v2(&[0x07, 1], 1);
    // (case, request, whether it's answered, the freeze callback)
    let cases: [(&str, Vec<u8>, bool, Event); 12] = [
        (
            "IMMEDIATE_FREEZE of all",
            request(ImmediateFreeze, &[ALL_COUNTERS]),
            true,
            Event::Freeze(all, immediate),
        ),
        (
            "IMMEDIATE_FREEZE of a 1-byte range",
            request(ImmediateFreeze, &[&counters(0, 10)]),
            true,
            Event::Freeze(zero_to_ten, immediate),
        ),
        (
            "IMMEDIATE_FREEZE of a 2-byte range",
            request(ImmediateFreeze, &[COUNTERS_256_TO_272]),
            true,
            Event::Freeze(PointIndices::Range(256, 272), immediate),
        ),
        (
            "IMMEDIATE_FREEZE_NO_RESPONSE of all",
            request(ImmediateFreezeNoResponse, &[ALL_COUNTERS]),
            false,
            Event::Freeze(all, immediate),
        ),
        (
            "IMMEDIATE_FREEZE_NO_RESPONSE of a range",
            request(ImmediateFreezeNoResponse, &[&counters(0, 10)]),
            false,
            Event::Freeze(zero_to_ten, immediate),
        ),
        (
            "FREEZE_CLEAR of all",
            request(FreezeClear, &[ALL_COUNTERS]),
            true,
            Event::Freeze(all, and_clear),
        ),
        (
            "FREEZE_CLEAR of a range",
            request(FreezeClear, &[&counters(0, 10)]),
            true,
            Event::Freeze(zero_to_ten, and_clear),
        ),
        (
            "FREEZE_CLEAR_NO_RESPONSE of all",
            request(FreezeClearNoResponse, &[ALL_COUNTERS]),
            false,
            Event::Freeze(all, and_clear),
        ),
        (
            "FREEZE_CLEAR_NO_RESPONSE of a range",
            request(FreezeClearNoResponse, &[&counters(0, 10)]),
            false,
            Event::Freeze(zero_to_ten, and_clear),
        ),
        (
            "FREEZE_AT_TIME of all",
            request(FreezeAtTime, &[&g50v2_one, ALL_COUNTERS]),
            true,
            Event::Freeze(all, PERIODICALLY),
        ),
        (
            "FREEZE_AT_TIME with a 2-byte count of g50v2, of a range",
            request(FreezeAtTime, &[&g50v2(&[0x08, 1, 0], 1), &counters(3, 4)]),
            true,
            Event::Freeze(PointIndices::Range(3, 4), PERIODICALLY),
        ),
        (
            "FREEZE_AT_TIME_NO_RESPONSE of all",
            request(FreezeAtTimeNoResponse, &[&g50v2_one, ALL_COUNTERS]),
            false,
            Event::Freeze(all, PERIODICALLY),
        ),
    ];

    for (case, request, answered, callback) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();

            harness.send_and_process(&request);
            if answered {
                harness.expect_response(&empty_response(0, 0));
            }
            harness.check_events(&[callback]);
        });
    }
}

/// FREEZE_AT_TIME needs exactly one time and interval before the counters, which aren't frozen
/// without one
#[test]
fn freeze_at_time_without_one_time_and_interval_sets_parameter_error() {
    let cases: [(&str, &[&[u8]]); 3] = [
        ("no g50v2", &[ALL_COUNTERS]),
        ("two g50v2", &[&g50v2(&[0x07, 2], 2), ALL_COUNTERS]),
        // the error comes from the count alone, not from counters without a time
        ("two g50v2 without counters", &[&g50v2(&[0x07, 2], 2)]),
    ];

    for (case, headers) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();

            harness.test_request_response(
                &request(FunctionCode::FreezeAtTime, headers),
                &empty_response(0, iin2::PARAMETER_ERROR),
            );
        });
    }
}

/// Counters are frozen with the schedule before them: those after an invalid schedule aren't
/// frozen, with an earlier schedule or at all, and each valid schedule replaces the one before it.
/// The response reports the errors of all the headers
#[test]
fn freeze_at_time_freezes_each_schedules_counters_with_its_own_schedule() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    let (first, at_first) = schedule(0x11, 1000);
    let invalid = g50v2(&[0x07, 2], 2);
    let (third, at_third) = schedule(0x33, 3000);

    harness.test_request_response(
        &request(
            FunctionCode::FreezeAtTime,
            &[
                &first,
                &counters(0, 1),
                ALL_COUNTER_EVENTS,
                &invalid,
                &counters(2, 3),
                &third,
                &counters(4, 5),
                &first,
                &counters(6, 7),
            ],
        ),
        &empty_response(0, iin2::OBJECT_UNKNOWN | iin2::PARAMETER_ERROR),
    );

    harness.check_events(&[
        Event::Freeze(PointIndices::Range(0, 1), at_first),
        Event::Freeze(PointIndices::Range(4, 5), at_third),
        Event::Freeze(PointIndices::Range(6, 7), at_first),
    ]);
}

/// A header of an object that can't be frozen sets OBJECT_UNKNOWN, and the counters of the next
/// header are still frozen
#[test]
fn freeze_of_an_object_that_cannot_be_frozen_sets_object_unknown() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    harness.test_request_response(
        &request(
            FunctionCode::ImmediateFreeze,
            &[ALL_COUNTER_EVENTS, ALL_COUNTERS],
        ),
        &empty_response(0, iin2::OBJECT_UNKNOWN),
    );

    harness.check_events(&[Event::Freeze(
        PointIndices::All,
        FreezeType::ImmediateFreeze,
    )]);
}

/// Each header's freeze gets its own call, in request order, and the response reports the error
/// of any of them
#[test]
fn freeze_of_two_headers_reports_the_error_of_the_first() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.application_data.lock().unwrap().freeze_results =
        [Err(RequestError::NotSupported), Ok(())].into();

    harness.test_request_response(
        &request(
            FunctionCode::ImmediateFreeze,
            &[&counters(0, 1), &counters(2, 3)],
        ),
        &empty_response(0, iin2::OBJECT_UNKNOWN),
    );

    harness.check_events(&[
        Event::Freeze(PointIndices::Range(0, 1), FreezeType::ImmediateFreeze),
        Event::Freeze(PointIndices::Range(2, 3), FreezeType::ImmediateFreeze),
    ]);
}

/// A freeze is admitted with 16,384 units of work and rejected with one more, a schedule (g50v2,
/// with a count) costing what a header of all counters does. Catches an off-by-one at the budget,
/// a freeze that isn't priced, a schedule that isn't, and a rejected freeze that runs any header
#[test]
fn a_freeze_is_admitted_up_to_the_work_budget() {
    let (schedule, periodically) = schedule(FREEZE_TIME, FREEZE_INTERVAL);
    // (case, the function, the headers at the budget, and the freezes they call and their type)
    let cases = [
        (
            "immediate",
            FunctionCode::ImmediateFreeze,
            vec![ALL_COUNTERS; 16],
            16,
            FreezeType::ImmediateFreeze,
        ),
        (
            "at a time",
            FunctionCode::FreezeAtTime,
            [vec![schedule.as_slice()], vec![ALL_COUNTERS; 15]].concat(),
            15,
            periodically,
        ),
    ];
    for (case, function, at_budget, freezes, freeze) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();

            harness.test_request_response(&request(function, &at_budget), &empty_response(0, 0));
            let frozen = Event::Freeze(PointIndices::All, freeze);
            harness.check_events(&vec![frozen; freezes]);

            let counter_0 = counters(0, 0);
            let over = [at_budget.as_slice(), &[counter_0.as_slice()]].concat();
            harness.test_request_response(
                &app_request(function, 1, &over),
                &empty_response(1, iin2::PARAMETER_ERROR),
            );
            harness.check_no_events();
        });
    }
}
