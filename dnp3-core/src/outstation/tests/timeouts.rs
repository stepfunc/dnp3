// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Each timer runs for its own configured duration: the select timeout, and no keep-alive at all
//! when it is disabled. The session model's fixed cases pin the confirm timeout and the unsolicited
//! retry delay. `request_intake.rs` checks that advancing the core harness's clock stops at every
//! deadline on the way

use crate::app::Period;
use core::time::Duration;

use crate::app::{FunctionCode, Timeout};
use crate::outstation::config::OutstationConfig;
use crate::outstation::traits::OperateType;

use super::harness::*;

const CONFIRM_TIMEOUT: Duration = Duration::from_secs(2);
const SELECT_TIMEOUT: Duration = Duration::from_secs(7);
const RETRY_DELAY: Duration = Duration::from_secs(11);

/// the configuration with a different duration for each timer
fn with_distinct_timeouts(mut config: OutstationConfig) -> OutstationConfig {
    config.confirm_timeout = Timeout::from_secs(CONFIRM_TIMEOUT.as_secs()).unwrap();
    config.select_timeout = Timeout::from_secs(SELECT_TIMEOUT.as_secs()).unwrap();
    config.unsolicited_retry_delay = Period::saturating(RETRY_DELAY);
    config
}

#[test]
fn operate_is_accepted_at_the_select_timeout_and_rejected_one_millisecond_later() {
    let mut outstation = TestOutstation::new(with_distinct_timeouts(get_default_config()));
    let mut harness = outstation.begin();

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
    let mut outstation = TestOutstation::new(without_keep_alive(get_default_config()));
    let mut harness = outstation.begin();

    harness.advance(LONG_IDLE);
    harness.expect_nothing_sent();
    harness.check_no_events();

    harness.test_request_response(&read_class_0(0), &empty_response(0, 0));
}
