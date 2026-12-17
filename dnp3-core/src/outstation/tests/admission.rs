// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Admission of whole requests: one with more object headers outside a READ than
//! `max_non_read_headers`, or naming more records than the work budget allows, is rejected before
//! anything in it runs. A function that responds answers it with IIN2.2, and a function without a
//! response and a broadcast stay silent. A repeat of a request other than a READ gets the same
//! answer, and a repeated READ is priced again, as any repeated READ is answered afresh. A READ
//! resent in the solicited confirm wait is never priced again. What a header names, and the budget, are pinned in `database/budget_tests.rs`,
//! and a READ with more headers than the cap in `read_limits.rs`.

use crate::app::measurement::{BinaryInput, Counter};
use crate::app::{FunctionCode, Timestamp};
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::database::{
    Add, BinaryInputConfig, CounterConfig, Database, EventClass, Remove,
};
use crate::outstation::tests::harness::header::{ALL_BINARY, ALL_COUNTERS};
use crate::outstation::tests::harness::*;
use crate::outstation::traits::BroadcastAction;
use crate::outstation::{FreezeType, PointIndices};
use crate::util::test_support::named_case;

/// a request of `function` with sequence `seq` that freezes all counters `count` times
fn freezes(function: FunctionCode, seq: u8, count: usize) -> Vec<u8> {
    app_request(function, seq, &vec![ALL_COUNTERS; count])
}

/// the callbacks of `count` immediate freezes of all counters
fn frozen(count: usize) -> Vec<Event> {
    vec![Event::Freeze(PointIndices::All, FreezeType::ImmediateFreeze); count]
}

fn add_counters(db: &mut Database, count: u16) {
    for index in 0..count {
        db.add(index, None, CounterConfig::default());
    }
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
                &freezes(FunctionCode::ImmediateFreeze, 0, fits),
                &empty_response(0, 0),
            );
            harness.check_events(&frozen(fits));

            harness.test_request_response(
                &freezes(FunctionCode::ImmediateFreeze, 1, fits + 1),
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

    let rejected = freezes(FunctionCode::ImmediateFreezeNoResponse, 1, 129);
    for _ in 0..2 {
        harness.send_and_process(&rejected);
        harness.expect_nothing_sent();
        harness.check_no_events();
    }
}

/// Catches pricing or running the repeat of a rejected request other than a READ again, which,
/// once the database shrinks enough to admit it, runs the freezes, and a rejected request that
/// doesn't become the last request
#[test]
fn a_repeat_of_a_rejected_non_read_gets_the_same_answer() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    // 1000 counters allow 8000 records, and 9 freezes of all of them name 9000; once 600 are
    // removed, the 3600 they name would fit the minimum of 4096
    harness.transaction(|db| add_counters(db, 1000));

    let request = freezes(FunctionCode::ImmediateFreeze, 0, 9);
    let rejected = empty_response(0, iin2::PARAMETER_ERROR);
    harness.test_request_response(&request, &rejected);
    harness.transaction(|db| {
        for index in 400..1000 {
            Remove::<Counter>::remove(db, index);
        }
    });
    harness.test_request_response(&request, &rejected);
    harness.check_no_events();
}

/// The time the application's clock reads, distinct in each byte
const CLOCK: u64 = 0x0000_0605_0403_0201;

/// Catches answering the repeat of a rejected READ with the stored rejection: a repeated READ is
/// answered afresh, so once the database shrinks enough to admit it, it gets the data; and asking
/// the application for the time a rejected READ names
#[test]
fn a_repeat_of_a_rejected_read_is_priced_again() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.application_data.lock().unwrap().current_time = Some(Timestamp::new(CLOCK));
    // 1000 binary inputs allow 8000 records, and 9 headers of all of them name 9000; 10 points
    // name 90
    harness.transaction(|db| add_binaries(db, 1000, 0));

    let headers = [[ALL_BINARY; 9].as_slice(), &[header::TIME]].concat();
    let request = read(&headers);
    harness.test_request_response(&request, &empty_response(0, iin2::PARAMETER_ERROR));
    harness.check_no_events();
    harness.transaction(|db| {
        for index in 10..1000 {
            Remove::<BinaryInput>::remove(db, index);
        }
    });
    let objects = [g50v1(CLOCK), g1v2_values(0, &[RESTART_FLAG; 10]).repeat(9)].concat();
    harness.test_request_response(&request, &with_objects(empty_response(0, 0), &objects));
    harness.check_events(&[Event::CurrentTime]);
}

/// Catches pricing a READ retransmitted during the solicited confirm wait, which is resent
/// without being selected again: priced against a database that has grown since, it would be
/// rejected as a new request
#[test]
fn a_read_resent_in_the_solicited_confirm_wait_is_not_priced_again() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    // 800 binary inputs and 100 counters allow 7200 records, which 9 headers of all the binary
    // inputs name exactly; one more binary input puts them over
    harness.transaction(|db| {
        add_binaries(db, 800, 0);
        add_counters(db, 100);
    });

    // the response takes several fragments, so the first awaits its confirm
    let request = read(&[ALL_BINARY; 9]);
    harness.send_and_process(&request);
    let first = harness.next_response();
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.transaction(|db| {
        db.add(800, Some(EventClass::Class1), BinaryInputConfig::default());
    });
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
            // a broadcast is one segment, too short for more headers than the maximum, so it
            // names more records than the budget: 9000 counters, where 1000 allow 8000
            harness.transaction(|db| add_counters(db, 1000));

            harness.send_broadcast(BroadcastConfirmMode::NotRequired, &freezes(function, 0, 9));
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
