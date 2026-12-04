// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Each timer runs for its own configured duration: the select timeout, and no keep-alive at all
//! when it is disabled. The session model's fixed cases pin the confirm timeout and the unsolicited
//! retry delay. `request_intake.rs` checks that advancing the core harness's clock stops at every
//! deadline on the way

use std::time::Duration;

use crate::app::{FunctionCode, Timeout};
use crate::decode::DecodeLevel;
use crate::outstation::config::OutstationConfig;
use crate::outstation::traits::OperateType;
use crate::util::test_support::watchdog;

use super::harness::core_harness::new_harness;
use super::harness::link::{from_master, LinkHarness, MASTER};
use super::harness::*;

const CONFIRM_TIMEOUT: Duration = Duration::from_secs(2);
const SELECT_TIMEOUT: Duration = Duration::from_secs(7);
const RETRY_DELAY: Duration = Duration::from_secs(11);

/// the configuration with a different duration for each timer
fn with_distinct_timeouts(mut config: OutstationConfig) -> OutstationConfig {
    config.confirm_timeout = Timeout::from_secs(CONFIRM_TIMEOUT.as_secs()).unwrap();
    config.select_timeout = Timeout::from_secs(SELECT_TIMEOUT.as_secs()).unwrap();
    config.unsolicited_retry_delay = RETRY_DELAY;
    config
}

#[test]
fn operate_is_accepted_at_the_select_timeout_and_rejected_one_millisecond_later() {
    let mut harness = new_harness(with_distinct_timeouts(get_default_config()));

    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 0, 7),
        &g41v2_response(0, status::SUCCESS),
    );
    harness.check_events(&selected());
    harness.advance(SELECT_TIMEOUT);
    harness.test_request_response(
        &g41v2_control(FunctionCode::Operate, 1, 7),
        &g41v2_response(1, status::SUCCESS),
    );
    harness.check_events(&operated(OperateType::SelectBeforeOperate));

    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 2, 7),
        &g41v2_response(2, status::SUCCESS),
    );
    harness.check_events(&selected());
    harness.advance(SELECT_TIMEOUT + Duration::from_millis(1));
    harness.test_request_response(
        &g41v2_control(FunctionCode::Operate, 3, 7),
        &g41v2_response(3, status::TIMEOUT),
    );
}

/// long enough for any timer the outstation could have set to expire many times over
const LONG_IDLE: Duration = Duration::from_secs(4 * 60 * 60);

#[test]
fn outstation_without_keep_alive_sends_nothing_while_idle_and_still_answers() {
    let mut harness = new_harness(without_keep_alive(get_default_config()));

    harness.advance(LONG_IDLE);
    harness.expect_no_response();
    harness.check_no_events();

    harness.test_request_response(&read_class_0(0), &empty_response(0, 0));
}

// catches a session owner whose own database accesses notify: each idle scan for unsolicited
// events wakes the session again at once, so paused time never advances and the watchdog fires;
// and a driver that a transaction through the handle doesn't wake, so the event is never sent.
// Both are the Tokio driver's, so this runs on it
#[tokio::test(start_paused = true)]
async fn outstation_without_keep_alive_sends_an_unsolicited_response_after_a_long_idle() {
    watchdog(async {
        let mut harness = LinkHarness::new(
            without_keep_alive(get_default_unsolicited_config()),
            DecodeLevel::nothing(),
        );
        harness.expect_response(MASTER, &null_unsolicited(0)).await;
        harness.check_events(&[Event::EnterUnsolicitedConfirmWait(0)]);
        harness.send(&from_master(&unsolicited_confirm(0))).await;
        harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
        harness.send(&from_master(ENABLE_UNSOLICITED_SEQ_0)).await;
        harness.expect_response(MASTER, &empty_response(0, 0)).await;

        tokio::time::sleep(LONG_IDLE).await;
        harness.expect_nothing();

        harness.handle.database.transaction(add_binary_event);
        harness
            .expect_response(MASTER, &unsolicited(1, 0x80, &g2v1_events(0..1)))
            .await;
        harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    })
    .await;
}
