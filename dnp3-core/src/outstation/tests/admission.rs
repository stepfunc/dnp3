// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Admission of whole requests: one with more object headers outside a READ than
//! `max_non_read_headers`, or asking for more work than one request may, is rejected before
//! anything in it runs. A function that responds answers it with IIN2.2, and a function without a
//! response and a broadcast stay silent. A repeat of a request other than a READ gets the same
//! answer, and a repeated READ is admitted again, as any repeated READ is answered afresh. A READ
//! resent in the solicited confirm wait is never run again. The work of each header is pinned with
//! admission, the work budget of a READ in `read_limits.rs` and of an ASSIGN_CLASS in
//! `assign_class.rs`, and a READ with more headers than the cap in `read_limits.rs`.

use crate::app::{FreezeInterval, FunctionCode, Timestamp};
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::tests::harness::header::{ALL_BINARY, ALL_COUNTERS};
use crate::outstation::tests::harness::*;
use crate::outstation::traits::BroadcastAction;
use crate::outstation::{FreezeType, PointIndices};
use crate::util::test_support::named_case;

/// g20v0, 8-bit start/stop, 0 to 0: the least work a header of points asks for
const COUNTER_0: &[u8] = &[20, 0, 0x00, 0, 0];

/// a request of `function` with sequence `seq` that freezes counter 0 `count` times
fn freezes_of_counter_0(function: FunctionCode, seq: u8, count: usize) -> Vec<u8> {
    app_request(function, seq, &vec![COUNTER_0; count])
}

/// a request of `function` with sequence `seq` that freezes all counters `count` times, 1,024
/// units of work each
fn freezes(function: FunctionCode, seq: u8, count: usize) -> Vec<u8> {
    app_request(function, seq, &vec![ALL_COUNTERS; count])
}

/// Catches an off-by-one in the cap, a cap that doesn't follow the setting, and a request over
/// the cap that runs any of its headers
#[test]
fn a_request_with_more_headers_than_the_maximum_is_rejected() {
    // (case, the configured maximum, the headers of the request that just fits)
    let cases = [
        ("the default", None, 128),
        ("a configured 10", Some(10), 10),
    ];
    for (case, max, fits) in cases {
        named_case(case, || {
            let mut config = get_default_config();
            if let Some(max) = max {
                config = config.max_non_read_headers(max);
            }
            let mut outstation = TestOutstation::new(config);
            let mut harness = outstation.begin();

            harness.test_request_response(
                &freezes_of_counter_0(FunctionCode::ImmediateFreeze, 0, fits),
                &empty_response(0, 0),
            );
            let frozen = Event::Freeze(PointIndices::Range(0, 0), FreezeType::ImmediateFreeze);
            harness.check_events(&vec![frozen; fits]);

            harness.test_request_response(
                &freezes_of_counter_0(FunctionCode::ImmediateFreeze, 1, fits + 1),
                &empty_response(1, iin2::PARAMETER_ERROR),
            );
            harness.check_no_events();
        });
    }
}

/// Catches answering an over-budget request of a function without a response, which stays
/// silent as it does when it's admitted, running any of its headers, and a rejection that leaves
/// the earlier request's response for its repeat to send
#[test]
fn a_request_without_a_response_over_the_maximum_is_silent() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.test_request_response(&record_current_time(0), &empty_response(0, 0));

    let rejected = freezes_of_counter_0(FunctionCode::ImmediateFreezeNoResponse, 1, 129);
    for _ in 0..2 {
        harness.send_and_process(&rejected);
        harness.expect_nothing_sent();
        harness.check_no_events();
    }
}

/// A freeze is admitted with 16,384 units of work and rejected with one more, a schedule (g50v2,
/// with a count) costing what a header of all counters does. Catches an off-by-one at the budget,
/// a freeze that isn't priced, a schedule that isn't, and a rejected freeze that runs any header
#[test]
fn a_freeze_is_admitted_up_to_the_work_budget() {
    let (time, interval) = (0xFF_u64, 0xDDCC_BBAA_u32);
    let schedule = [
        &[50, 2, 0x07, 1],
        &time.to_le_bytes()[..6],
        &interval.to_le_bytes()[..],
    ]
    .concat();
    let periodically = FreezeType::FreezeAtTime(FreezeInterval::PeriodicallyFreeze(
        Timestamp::new(time),
        interval,
    ));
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
            let frozen = Event::Freeze(PointIndices::All, freeze);

            harness.test_request_response(
                &app_request(function, 0, &at_budget),
                &empty_response(0, 0),
            );
            harness.check_events(&vec![frozen; freezes]);

            let over = [at_budget.as_slice(), &[COUNTER_0]].concat();
            harness.test_request_response(
                &app_request(function, 1, &over),
                &empty_response(1, iin2::PARAMETER_ERROR),
            );
            harness.check_no_events();
        });
    }
}

/// Catches admitting or running the repeat of a rejected request other than a READ again, which
/// a fresh rejection would show with the class 1 event added since in its IIN, and a rejected
/// request that doesn't become the last request
#[test]
fn a_repeat_of_a_rejected_non_read_gets_the_same_answer() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    let request = freezes(FunctionCode::ImmediateFreeze, 0, 17);
    let rejected = empty_response(0, iin2::PARAMETER_ERROR);
    harness.test_request_response(&request, &rejected);
    harness.transaction(add_binary_event);
    harness.test_request_response(&request, &rejected);
    harness.check_no_events();
}

/// Catches answering the repeat of a rejected READ with the stored rejection: a repeated READ is
/// answered afresh, so its rejection reports the class 1 event added since
#[test]
fn a_repeat_of_a_rejected_read_is_answered_afresh() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    let request = read(&[ALL_BINARY; 17]);
    harness.test_request_response(&request, &empty_response(0, iin2::PARAMETER_ERROR));
    harness.transaction(add_binary_event);
    harness.test_request_response(
        &request,
        &solicited(
            0,
            false,
            iin1::RESTART | iin1::CLASS_1,
            iin2::PARAMETER_ERROR,
        ),
    );
}

/// Catches running a READ retransmitted during the solicited confirm wait again, which is resent
/// as it was sent: selected again, its first fragment would report the value and the event of the
/// binary input updated since
#[test]
fn a_read_resent_in_the_solicited_confirm_wait_is_not_run_again() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| add_binaries(db, 800, 0));

    // the response takes several fragments, so the first awaits its confirm
    let request = read(&[ALL_BINARY; 9]);
    harness.send_and_process(&request);
    let first = harness.next_response();
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.transaction(|db| set_binary(db, 0, true));
    harness.test_request_response(&request, &first);
    harness.check_no_events();
}

/// Catches answering or running a broadcast over budget, and pricing a broadcast the
/// configuration ignores or whose function isn't broadcast, which would report it over budget
/// instead of ignored or unsupported
#[test]
fn a_broadcast_over_budget_is_ignored() {
    let freeze = FunctionCode::ImmediateFreezeNoResponse;
    // (case, whether the outstation processes broadcasts, the function, the action it reports)
    let cases = [
        ("processed", true, freeze, BroadcastAction::OverBudget),
        (
            "ignored by configuration",
            false,
            freeze,
            BroadcastAction::IgnoredByConfiguration,
        ),
        (
            "unsupported function",
            true,
            FunctionCode::ImmediateFreeze,
            BroadcastAction::UnsupportedFunction(FunctionCode::ImmediateFreeze),
        ),
    ];
    for (case, process, function, action) in cases {
        named_case(case, || {
            let mut outstation =
                TestOutstation::new(get_default_config().process_broadcast(process));
            let mut harness = outstation.begin();
            // a broadcast is one segment, too short for more headers than the maximum, so it asks
            // for more work than the budget: 17 freezes of all counters
            harness.send_broadcast(BroadcastConfirmMode::NotRequired, &freezes(function, 0, 17));
            harness.expect_nothing_sent();
            harness.check_events(&[Event::BroadcastReceived(function, action)]);
        });
    }
}

/// Catches stopping the retries of the unsolicited response for a DISABLE_UNSOLICITED rejected
/// over budget, which does nothing, as one that's processed stops them
#[test]
fn a_disable_unsolicited_over_the_maximum_leaves_the_retries() {
    let mut outstation = TestOutstation::new(get_default_unsolicited_config());
    let mut harness = outstation.begin_unsolicited();
    let unsolicited = harness.send_unsolicited_event();

    harness.test_request_response(
        &app_request(FunctionCode::DisableUnsolicited, 0, &[header::CLASS_1; 129]),
        &empty_response(0, iin2::PARAMETER_ERROR),
    );

    harness.advance_to_next_deadline();
    harness.expect_response(&unsolicited);
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, true)]);
}
