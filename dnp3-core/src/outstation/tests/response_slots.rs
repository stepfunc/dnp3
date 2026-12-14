// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The solicited and unsolicited responses the outstation keeps to send again: each resend is the
//! bytes of the response it repeats, whatever was built in either slot since

use crate::app::control::CommandStatus;
use crate::app::{BufferSize, FunctionCode};
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::*;
use crate::outstation::tests::harness::header::ALL_COUNTERS;
use crate::outstation::tests::harness::*;
use crate::outstation::traits::OperateType;
use crate::outstation::{FreezeType, PointIndices};

/// the response, with the restart IIN and `iin2`, that echoes a g41v2 control at index 7 with
/// `status`
fn control_echo(seq: u8, iin2: u8, status: CommandStatus) -> Vec<u8> {
    with_objects(empty_response(seq, iin2), &g41v2_object(7, status.as_u8()))
}

/// a SELECT of 70 g41v2 controls, whose echo doesn't fit in a minimum fragment
fn select_that_does_not_fit(seq: u8) -> Vec<u8> {
    counted_g41v2_request(seq, FunctionCode::Select, 70)
}

fn set_processing_delay(harness: &CoreHarness, delay: u16) {
    harness.application_data.lock().unwrap().processing_delay = delay;
}

/// minimum solicited fragments and room for the events of a two-fragment READ
fn min_fragment_config() -> OutstationConfig {
    let mut config = get_default_config();
    config.solicited_buffer_size = BufferSize::min();
    config
}

/// room for the events of a two-fragment READ
fn events_database() -> DatabaseConfig {
    DatabaseConfig::new(EventBufferConfig::all_classes(100))
}

/// a session of `outstation`, configured for minimum fragments, with one more event than fits in
/// the first of a series
fn two_fragment_harness(outstation: &mut TestOutstation) -> (CoreHarness<'_>, Vec<u8>, Vec<u8>) {
    let mut harness = outstation.begin();
    let count = EVENTS_IN_MIN_FRAGMENT + 1;
    harness.transaction(|db| add_binaries(db, count, count));

    let first = with_objects(
        response_header(FIR_CON, iin1::RESTART | iin1::CLASS_1, 0),
        &g2v1_events(0..count - 1),
    );
    let second = with_objects(
        response_header(FIN_CON | 1, iin1::RESTART, 0),
        &g2v1_events(count - 1..count),
    );
    assert_eq!(first.len(), <BufferSize>::MIN);
    (harness, first, second)
}

/// let the unsolicited confirm wait time out and expect the response sent again
fn expect_unsolicited_retry(harness: &mut CoreHarness, seq: u8, expected: &[u8]) {
    harness.advance_to_next_deadline();
    harness.expect_response(expected);
    harness.check_events(&[Event::UnsolicitedConfirmTimeout(seq, true)]);
}

// ---------- failed and partial builds ----------

/// a partial unsolicited response, with the events that fit, is sent again unchanged, and the
/// rest follow in the next series
#[test]
fn partial_unsolicited_response_is_resent_byte_for_byte() {
    let mut config = get_default_unsolicited_config();
    config.unsolicited_buffer_size = BufferSize::min();
    let mut outstation = TestOutstation::with_database(config, events_database());
    let mut harness = outstation.begin_unsolicited();

    let count = EVENTS_IN_MIN_FRAGMENT + 1;
    harness.transaction(|db| add_binaries(db, count, count));
    let first = unsolicited(1, iin1::RESTART | iin1::CLASS_1, &g2v1_events(0..count - 1));
    assert_eq!(first.len(), <BufferSize>::MIN);
    harness.expect_response(&first);
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

    expect_unsolicited_retry(&mut harness, 1, &first);
    expect_unsolicited_retry(&mut harness, 1, &first);

    harness.confirm_unsolicited(1, 0..u64::from(count - 1), class_1_binaries(1));

    let second = unsolicited(2, iin1::RESTART, &g2v1_events(count - 1..count));
    harness.expect_response(&second);
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(2)]);
    expect_unsolicited_retry(&mut harness, 2, &second);
}

/// a control response that doesn't fit is an error without objects, even after a response with
/// objects, and its repeat is the same error
#[test]
fn control_response_that_does_not_fit_is_resent_without_objects() {
    let mut outstation = TestOutstation::with_database(min_fragment_config(), events_database());
    let mut harness = outstation.begin();
    set_processing_delay(&harness, 0x1234);

    harness.test_request_response(
        &delay_measure(0),
        &with_objects(empty_response(0, 0), &g52v2(0x1234)),
    );

    let select = select_that_does_not_fit(1);
    let error = empty_response(1, iin2::PARAMETER_ERROR);
    harness.test_request_response(&select, &error);
    harness.test_request_response(&select, &error);
}

// ---------- control responses ----------

/// the response echoes the statuses the controls returned, not SUCCESS, and a repeat sends it again
/// without executing them
#[test]
fn control_response_is_the_executed_echo() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.set_control_status(7, CommandStatus::NotSupported);

    let direct_operate = g41v2_control(FunctionCode::DirectOperate, 0, 7);
    let expected = control_echo(0, iin2::PARAMETER_ERROR, CommandStatus::NotSupported);
    harness.test_request_response(&direct_operate, &expected);
    harness.check_events(&operated(OperateType::DirectOperate));

    harness.set_control_status(7, CommandStatus::Success);
    harness.test_request_response(&direct_operate, &expected);
}

/// a control refused because its echo doesn't fit is answered from the solicited slot, so the
/// unsolicited response it interrupts is sent again unchanged
#[test]
fn refused_control_in_the_unsolicited_confirm_wait_leaves_the_unsolicited_response() {
    let mut config = get_default_unsolicited_config();
    config.solicited_buffer_size = BufferSize::min();
    let mut outstation = TestOutstation::with_database(config, default_database());
    let mut harness = outstation.begin_unsolicited();
    let unsolicited = harness.send_unsolicited_event();

    let select = select_that_does_not_fit(1);
    let error = empty_response(1, iin2::PARAMETER_ERROR);
    harness.test_request_response(&select, &error);
    harness.test_request_response(&select, &error);
    harness.check_no_events();

    expect_unsolicited_retry(&mut harness, 1, &unsolicited);

    harness.confirm_unsolicited(1, 0..1, empty_buffer_state());

    // and the error is still the response to the SELECT from idle
    harness.test_request_response(&select, &error);
}

/// a control that the handler fails, during the unsolicited confirm wait: its response and repeats
/// are the executed echo, and the unsolicited retry is unchanged
#[test]
fn failed_control_in_the_unsolicited_confirm_wait_repeats_the_executed_echo() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();
    let unsolicited = harness.send_unsolicited_event();
    harness.set_control_status(7, CommandStatus::HardwareError);

    let direct_operate = g41v2_control(FunctionCode::DirectOperate, 1, 7);
    let echo = control_echo(1, 0, CommandStatus::HardwareError);
    harness.test_request_response(&direct_operate, &echo);
    harness.check_events(&operated(OperateType::DirectOperate));

    harness.set_control_status(7, CommandStatus::Success);
    harness.test_request_response(&direct_operate, &echo);
    harness.check_no_events();

    expect_unsolicited_retry(&mut harness, 1, &unsolicited);

    harness.confirm_unsolicited(1, 0..1, empty_buffer_state());

    // from idle, the repeat is still the executed echo
    harness.test_request_response(&direct_operate, &echo);
}

// ---------- an empty response after a populated one ----------

/// a request that ends a series with an empty response leaves none of the fragment's objects
#[test]
fn empty_response_after_a_fragment_has_no_objects() {
    let mut outstation = TestOutstation::with_database(min_fragment_config(), events_database());
    let (mut harness, first, _) = two_fragment_harness(&mut outstation);

    harness.test_request_response(&read_class_1(0), &first);
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    // the unconfirmed events are reported again
    let empty = solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0);
    harness.test_request_response(&record_current_time(1), &empty);
    harness.check_events(&[Event::SolicitedConfirmWaitNewRequest]);
    harness.test_request_response(&record_current_time(1), &empty);
    harness.check_no_events();

    // and the series starts again
    let again = with_objects(
        response_header(FIR_CON | 2, iin1::RESTART | iin1::CLASS_1, 0),
        &g2v1_events(0..EVENTS_IN_MIN_FRAGMENT),
    );
    harness.test_request_response(&read_class_1(2), &again);
    harness.check_events(&[Event::EnterSolicitedConfirmWait(2)]);
}

// ---------- clear and rebuild ----------

/// a request without a response leaves nothing to repeat, and the next request builds its own
#[test]
fn no_ack_request_clears_the_response_and_the_next_request_rebuilds_it() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    set_processing_delay(&harness, 0x1234);

    harness.test_request_response(
        &delay_measure(0),
        &with_objects(empty_response(0, 0), &g52v2(0x1234)),
    );

    let no_ack = g41v2_control(FunctionCode::DirectOperateNoResponse, 1, 7);
    harness.send_and_process(&no_ack);
    harness.check_events(&operated(OperateType::DirectOperateNoAck));
    harness.expect_nothing_sent();
    harness.send_and_process(&no_ack);
    harness.check_no_events();
    harness.expect_nothing_sent();

    // the DELAY_MEASURE isn't the last request any more, so it's answered again
    set_processing_delay(&harness, 0x5678);
    let rebuilt = with_objects(empty_response(0, 0), &g52v2(0x5678));
    harness.test_request_response(&delay_measure(0), &rebuilt);

    set_processing_delay(&harness, 0x9ABC);
    harness.test_request_response(&delay_measure(0), &rebuilt);
}

/// a freeze without a response leaves nothing to repeat either: its repeat isn't answered with the
/// response before it
#[test]
fn no_response_freeze_clears_the_response() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    set_processing_delay(&harness, 0x1234);

    harness.test_request_response(
        &delay_measure(0),
        &with_objects(empty_response(0, 0), &g52v2(0x1234)),
    );

    let freeze = app_request(FunctionCode::ImmediateFreezeNoResponse, 1, &[ALL_COUNTERS]);
    harness.send_and_process(&freeze);
    harness.check_events(&[Event::Freeze(
        PointIndices::All,
        FreezeType::ImmediateFreeze,
    )]);
    harness.expect_nothing_sent();
    harness.send_and_process(&freeze);
    harness.check_no_events();
    harness.expect_nothing_sent();
}

/// a new connection keeps neither response: the unsolicited events go in a new series, and the
/// solicited request is answered again
#[test]
fn reconnect_rebuilds_both_responses() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();
    set_processing_delay(&harness, 0x1234);
    harness.test_request_response(
        &delay_measure(1),
        &with_objects(empty_response(1, 0), &g52v2(0x1234)),
    );
    harness.send_unsolicited_event();

    // the connection is lost, and the next begins another session
    drop(harness);
    let mut harness = outstation.begin();
    set_processing_delay(&harness, 0x5678);

    harness.expect_response(&unsolicited(2, iin1::RESTART, &g2v1_events(0..1)));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(2)]);

    harness.test_request_response(
        &delay_measure(1),
        &with_objects(empty_response(1, 0), &g52v2(0x5678)),
    );
}

// ---------- interleaved solicited and unsolicited slots ----------

/// solicited responses with objects, built during the unsolicited confirm wait, are repeated
/// from their own slot, and the unsolicited retry from its own
#[test]
fn solicited_responses_in_the_unsolicited_confirm_wait_leave_the_unsolicited_response() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();
    set_processing_delay(&harness, 0x1234);
    let unsolicited = harness.send_unsolicited_event();

    let delay = with_objects(empty_response(1, 0), &g52v2(0x1234));
    harness.test_request_response(&delay_measure(1), &delay);
    set_processing_delay(&harness, 0x5678);
    harness.test_request_response(&delay_measure(1), &delay);

    let direct_operate = g41v2_control(FunctionCode::DirectOperate, 2, 7);
    let echo = control_echo(2, 0, CommandStatus::Success);
    harness.test_request_response(&direct_operate, &echo);
    harness.check_events(&operated(OperateType::DirectOperate));
    harness.test_request_response(&direct_operate, &echo);
    harness.check_no_events();

    expect_unsolicited_retry(&mut harness, 1, &unsolicited);

    harness.confirm_unsolicited(1, 0..1, empty_buffer_state());

    // from idle, the repeat is the stored echo
    harness.test_request_response(&direct_operate, &echo);
}

/// an unsolicited response built after a solicited one leaves the solicited response to repeat
#[test]
fn unsolicited_response_in_idle_leaves_the_solicited_response() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();
    set_processing_delay(&harness, 0x1234);

    let delay = with_objects(empty_response(1, 0), &g52v2(0x1234));
    harness.test_request_response(&delay_measure(1), &delay);
    set_processing_delay(&harness, 0x5678);

    let unsolicited = harness.send_unsolicited_event();

    // during the unsolicited confirm wait
    harness.test_request_response(&delay_measure(1), &delay);
    expect_unsolicited_retry(&mut harness, 1, &unsolicited);

    harness.confirm_unsolicited(1, 0..1, empty_buffer_state());

    // and from idle
    harness.test_request_response(&delay_measure(1), &delay);
}
