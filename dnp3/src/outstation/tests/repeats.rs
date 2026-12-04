// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A repeated request gets the response to the original without being processed again, and only
//! the last request is a repeat's original

use crate::app::FunctionCode;
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::tests::harness::core_harness::{new_harness, CoreHarness};
use crate::outstation::tests::harness::*;
use crate::outstation::traits::{BroadcastAction, OperateType};
use crate::util::test_support::named_case;

fn direct_operate(seq: u8) -> Vec<u8> {
    g41v2_control(FunctionCode::DirectOperate, seq, 7)
}

/// DIRECT_OPERATE of g41v2 at index 7, answered and operated
fn operate_directly(harness: &mut CoreHarness) {
    harness.test_request_response(&direct_operate(0), &g41v2_response(0, status::SUCCESS));
    harness.check_events(&operated(OperateType::DirectOperate));
}

/// DIRECT_OPERATE_NO_RESPONSE of g41v2 at index 7 to the broadcast address of `mode`, operated
fn broadcast_operate(harness: &mut CoreHarness, mode: BroadcastConfirmMode) {
    harness.send_broadcast(
        mode,
        &g41v2_control(FunctionCode::DirectOperateNoResponse, 1, 7),
    );
    harness.check_events(&operated(OperateType::DirectOperateNoAck));
    harness.check_events(&[Event::BroadcastReceived(
        FunctionCode::DirectOperateNoResponse,
        BroadcastAction::Processed,
    )]);
}

#[test]
fn repeated_request_after_an_error_reply_gets_the_original_response() {
    let mut harness = new_harness(get_default_config());

    // with g52v2, a processing delay of 0
    let response = with_objects(empty_response(0, 0), &[0x34, 0x02, 0x07, 0x01, 0, 0]);
    harness.test_request_response(&delay_measure(0), &response);

    // an unknown function code
    harness.test_request_response(
        &[0xC1, 0x70],
        &empty_response(1, iin2::NO_FUNC_CODE_SUPPORT),
    );

    harness.send_and_process(&delay_measure(0));
    harness.expect_response(&response);
}

#[test]
fn repeated_operate_without_select_gets_the_same_status() {
    let mut harness = new_harness(get_default_config());
    let operate = g41v2_control(FunctionCode::Operate, 0, 7);
    let response = g41v2_response(0, status::NO_SELECT);

    harness.test_request_response(&operate, &response);
    harness.test_request_response(&operate, &response);
}

#[test]
fn request_after_a_malformed_request_during_unsolicited_confirm_wait_is_processed_again() {
    let direct_operate = direct_operate(3);
    let response = g41v2_response(3, status::SUCCESS);
    // a READ of g1v2 with a 1-byte start/stop qualifier but no start or stop
    let malformed = [0xC4, 0x01, 0x01, 0x02, 0x00];
    let malformed_response = empty_response(4, iin2::PARAMETER_ERROR);

    let mut harness = new_harness(get_default_unsolicited_config());

    // the null unsolicited response is never confirmed
    harness.expect_response(&null_unsolicited(0));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(0)]);

    harness.test_request_response(&direct_operate, &response);
    harness.check_events(&operated(OperateType::DirectOperate));

    // the malformed request becomes the last request, and its repeat is answered as before
    harness.test_request_response(&malformed, &malformed_response);
    harness.test_request_response(&malformed, &malformed_response);

    // so the direct operate isn't a repeat
    harness.test_request_response(&direct_operate, &response);
    harness.check_events(&operated(OperateType::DirectOperate));
}

#[test]
fn repeated_direct_operate_gets_the_original_response_after_the_iin_changes() {
    let mut harness = new_harness(get_default_config());

    operate_directly(&mut harness);

    // a class 1 event sets IIN1.1 in the responses that follow
    harness.transaction(add_binary_event);

    harness.test_request_response(&direct_operate(0), &g41v2_response(0, status::SUCCESS));

    // a new request reports the current IIN
    harness.test_request_response(
        &record_current_time(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
}

/// A broadcast between a request and its repeat doesn't change what the repeat matches, and its
/// IIN1.0 is left for the next new request's response, which asks for a confirm only if the
/// broadcast required one
#[test]
fn repeated_request_after_a_broadcast_leaves_the_broadcast_iin_for_the_next_response() {
    let cases = [
        (BroadcastConfirmMode::Optional, false),
        (BroadcastConfirmMode::NotRequired, false),
        (BroadcastConfirmMode::Mandatory, true),
    ];

    for (mode, con) in cases {
        named_case(format!("{mode:?}"), || {
            let mut harness = new_harness(get_default_config());

            operate_directly(&mut harness);
            broadcast_operate(&mut harness, mode);

            harness.test_request_response(&direct_operate(0), &g41v2_response(0, status::SUCCESS));

            harness.test_request_response(
                &record_current_time(1),
                &solicited(1, con, iin1::RESTART | iin1::BROADCAST, 0),
            );
            if con {
                harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);
            }
        });
    }
}

#[test]
fn repeated_request_whose_response_asked_for_a_confirm_waits_for_it_again() {
    // the echo of the direct operate, with CON for the broadcast that required a confirm
    let response = with_objects(
        solicited(0, true, iin1::RESTART | iin1::BROADCAST, 0),
        &g41v2_object(7, status::SUCCESS),
    );
    let mut harness = new_harness(get_default_config());

    broadcast_operate(&mut harness, BroadcastConfirmMode::Mandatory);

    harness.test_request_response(&direct_operate(0), &response);
    harness.check_events(&operated(OperateType::DirectOperate));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness.advance_to_next_deadline();
    harness.check_events(&[Event::SolicitedConfirmTimeout(0)]);

    harness.test_request_response(&direct_operate(0), &response);
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.send_and_process(&confirm(0));
    harness.check_events(&[
        Event::SolicitedConfirmReceived(0),
        Event::BeginConfirm,
        Event::EndConfirm(empty_buffer_state()),
    ]);

    // the confirm ended the broadcast's IIN1.0 and its confirm requirement
    harness.test_request_response(&record_current_time(1), &empty_response(1, 0));
}
