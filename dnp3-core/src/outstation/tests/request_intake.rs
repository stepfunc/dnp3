// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! How a request is answered in each state it can arrive in: idle, the solicited confirm wait and
//! the unsolicited confirm wait (IEEE 1815-2012 6.1, Table 6-1)

use core::time::Duration;

use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::app::FunctionCode;
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::database::{
    Add, BinaryInputConfig, Database, EventClass, Update, UpdateOptions,
};
use crate::outstation::tests::harness::*;
use crate::outstation::traits::{BroadcastAction, OperateType};
use crate::outstation::PointType;
use crate::util::test_support::named_case;

const fn unknown_function(seq: u8) -> [u8; 2] {
    [0xC0 | seq, 0x70]
}

/// a READ of g60v1 without its qualifier, answered with IIN2.2
const fn malformed(seq: u8) -> [u8; 3] {
    [0xC0 | seq, 0x01, 60]
}

/// a WRITE of g80 without its variation and qualifier, answered with IIN2.2
const fn malformed_write(seq: u8) -> [u8; 3] {
    [0xC0 | seq, 0x02, 80]
}

/// a DIRECT_OPERATE_NR of g41 without its variation and qualifier, which gets no response
const fn malformed_no_response(seq: u8) -> [u8; 3] {
    [0xC0 | seq, 0x06, 41]
}

/// READ class 1 with sequence 0 and one binary event, whose response waits for a confirm
fn enter_solicited_confirm_wait(harness: &mut CoreHarness) {
    harness.transaction(add_binary_event);
    let expected = g2v1_response(0, iin1::RESTART, 0, 0..1);
    harness.test_request_response(&read_class_1(0), &expected);
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
}

/// the null unsolicited response at startup, which is never confirmed in these tests
fn enter_unsolicited_confirm_wait(harness: &mut CoreHarness) {
    harness.expect_response(&null_unsolicited(0));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(0)]);
}

/// a broadcast RECORD_CURRENT_TIME, which gets no response
fn broadcast(harness: &mut CoreHarness, mode: BroadcastConfirmMode, seq: u8) {
    harness.send_broadcast(mode, &record_current_time(seq));
}

const BROADCAST_PROCESSED: Event =
    Event::BroadcastReceived(FunctionCode::RecordCurrentTime, BroadcastAction::Processed);

/// a request that changes nothing, answered with the IIN the outstation has now
fn probe(harness: &mut CoreHarness, seq: u8, iin1: u8) {
    harness.test_request_response(&record_current_time(seq), &solicited(seq, false, iin1, 0));
}

/// a DIRECT_OPERATE of g41v2 513 at index 7 with sequence `seq`, and its successful response, with
/// CON if `con` and `iin1`
fn direct_operate(seq: u8, con: bool, iin1: u8) -> (Vec<u8>, Vec<u8>) {
    let request = g41v2_control(FunctionCode::DirectOperate, seq, 7);
    (request, control_response(con, seq, iin1, status::SUCCESS))
}

/// Run `test` on a new harness in idle, and on another in the unsolicited confirm wait: the states
/// where a request is answered without waiting for a confirm, so a repeat of the last request gets
/// the stored response
fn in_idle_and_the_unsolicited_confirm_wait<F: Fn(&mut CoreHarness)>(test: F) {
    named_case("idle", || {
        test(&mut TestOutstation::new(get_default_config()).begin())
    });
    named_case("unsolicited confirm wait", || {
        let mut outstation = TestOutstation::new(get_default_unsolicited_config());
        let mut harness = outstation.begin();
        enter_unsolicited_confirm_wait(&mut harness);
        test(&mut harness);
    });
}

// ---------- repeats and malformed requests ----------

/// The malformed request becomes the last request, and its repeat is answered as before (a
/// no-response one stays silent), so the request before it is new again, each time. Catches a
/// malformed no-response request dropped before it's recorded as the last request. A malformed
/// READ in the unsolicited confirm wait is held instead (see
/// `held_rejected_read_becomes_the_last_request_when_it_is_answered`)
#[test]
fn malformed_request_in_idle_or_the_unsolicited_confirm_wait_replaces_the_repeat_history() {
    let malformed_response = empty_response(4, iin2::PARAMETER_ERROR);
    /// (case, the malformed request, its response if it gets one)
    type Row<'a> = (&'a str, &'a [u8], Option<&'a [u8]>);
    let cases: [Row; 2] = [
        ("WRITE", &malformed_write(4), Some(&malformed_response)),
        ("DIRECT_OPERATE_NR", &malformed_no_response(4), None),
    ];

    for (case, request, response) in cases {
        named_case(case, || {
            in_idle_and_the_unsolicited_confirm_wait(|harness| {
                let (direct_operate, direct_operate_response) =
                    direct_operate(3, false, iin1::RESTART);
                for _ in 0..2 {
                    harness.test_request_response(&direct_operate, &direct_operate_response);
                    harness.check_events(&operated(OperateType::DirectOperate));

                    for _ in 0..2 {
                        match response {
                            Some(response) => harness.test_request_response(request, response),
                            None => harness.test_request_no_response(request),
                        }
                    }
                }
            });
        });
    }
}

/// the unknown function code isn't a valid request, so the DIRECT_OPERATE is still the last
/// request and its repeat isn't operated again
#[test]
fn unknown_function_in_idle_or_the_unsolicited_confirm_wait_keeps_the_repeat_history() {
    in_idle_and_the_unsolicited_confirm_wait(|harness| {
        let (direct_operate, direct_operate_response) = direct_operate(0, false, iin1::RESTART);
        harness.test_request_response(&direct_operate, &direct_operate_response);
        harness.check_events(&operated(OperateType::DirectOperate));

        harness.test_request_response(
            &unknown_function(1),
            &empty_response(1, iin2::NO_FUNC_CODE_SUPPORT),
        );

        harness.test_request_response(&direct_operate, &direct_operate_response);
        harness.check_no_events();
    });
}

/// A malformed READ, or one over budget, in the unsolicited confirm wait is held like any READ
/// there, and becomes the last request only when it's answered, as a valid READ held there does.
/// While it's held, the DIRECT_OPERATE before it is still the last request, so the DIRECT_OPERATE
/// again is a repeat that gets its stored response without operating, and discards the held READ;
/// once the confirm ends the wait and the READ is answered, the DIRECT_OPERATE is new again and
/// operates. Catches a held READ of either kind recorded as the last request when it's received,
/// which operates in the first case, and one answered at once
#[test]
fn held_rejected_read_becomes_the_last_request_when_it_is_answered() {
    // 17 headers of all objects ask for 17,408 units of work
    let over_budget = app_request(FunctionCode::Read, 4, &vec![header::ALL_BINARY; 17]);
    let cases: [(&str, &[u8]); 2] = [("malformed", &malformed(4)), ("over budget", &over_budget)];
    for (case, read) in cases {
        for answered in [false, true] {
            named_case(format!("{case}, answered: {answered}"), || {
                let mut outstation = TestOutstation::new(get_default_unsolicited_config());
                let mut harness = outstation.begin();
                enter_unsolicited_confirm_wait(&mut harness);
                let (direct_operate, direct_operate_response) =
                    direct_operate(3, false, iin1::RESTART);
                harness.test_request_response(&direct_operate, &direct_operate_response);
                harness.check_events(&operated(OperateType::DirectOperate));

                harness.test_request_no_response(read);
                if answered {
                    harness.send_and_process(&unsolicited_confirm(0));
                    harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
                    harness.expect_response(&empty_response(4, iin2::PARAMETER_ERROR));

                    harness.test_request_response(&direct_operate, &direct_operate_response);
                    harness.check_events(&operated(OperateType::DirectOperate));
                } else {
                    harness.test_request_response(&direct_operate, &direct_operate_response);
                    harness.check_no_events();

                    // the repeat discarded the held READ
                    harness.send_and_process(&unsolicited_confirm(0));
                    harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
                    harness.expect_nothing_sent();
                }
            });
        }
    }
}

// ---------- malformed no-response requests ----------

/// Each no-response function code gets no response to object headers that don't parse, whether
/// the error is IIN2.2 or IIN2.1, while its responding counterpart, the control, still gets the
/// IIN2 response. Catches a malformed request answered with its IIN2 whatever its function
#[test]
fn malformed_no_response_request_gets_no_response() {
    let functions = [
        (
            FunctionCode::DirectOperateNoResponse,
            FunctionCode::DirectOperate,
        ),
        (
            FunctionCode::ImmediateFreezeNoResponse,
            FunctionCode::ImmediateFreeze,
        ),
        (
            FunctionCode::FreezeClearNoResponse,
            FunctionCode::FreezeClear,
        ),
        (
            FunctionCode::FreezeAtTimeNoResponse,
            FunctionCode::FreezeAtTime,
        ),
    ];
    // (case, the object header, the IIN2 of the response to the responding function)
    let headers: [(&str, &[u8], u8); 2] = [
        ("truncated header", &[41], iin2::PARAMETER_ERROR),
        (
            "unknown group and variation",
            &[0xAA, 0x55, 0x06],
            iin2::OBJECT_UNKNOWN,
        ),
    ];

    for (no_response, responding) in functions {
        for (case, header, iin2) in headers {
            named_case(format!("{no_response:?}, {case}"), || {
                let mut outstation = TestOutstation::new(get_default_config());
                let mut harness = outstation.begin();

                harness.test_request_no_response(&app_request(no_response, 0, &[header]));

                harness.test_request_response(
                    &app_request(responding, 1, &[header]),
                    &empty_response(1, iin2),
                );
            });
        }
    }
}

/// The silent request ends the wait, so the confirm of the READ's response that follows clears
/// nothing, and the next READ reports the event again. Catches a malformed no-response request
/// that leaves the wait running
#[test]
fn malformed_no_response_request_in_the_solicited_confirm_wait_ends_it_silently() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    enter_solicited_confirm_wait(&mut harness);

    harness.test_request_no_response(&malformed_no_response(1));
    harness.check_events(&[Event::SolicitedConfirmWaitNewRequest]);

    // idle ignores the confirm
    harness.send_and_process(&confirm(0));
    harness.expect_nothing_sent();
    harness.check_events(&[Event::UnexpectedConfirm(false, 0)]);

    let expected = g2v1_response(2, iin1::RESTART, 0, 0..1);
    harness.test_request_response(&read_class_1(2), &expected);
    harness.check_events(&[Event::EnterSolicitedConfirmWait(2)]);
    harness.confirm_solicited(2, 0..1, empty_buffer_state());
}

/// Catches a malformed no-response request that leaves the selection active, which the OPERATE
/// would then use
#[test]
fn malformed_no_response_request_between_select_and_operate_ends_the_selection() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    select(&mut harness, 1);

    harness.test_request_no_response(&malformed_no_response(5));

    operate(&mut harness, 2, status::NO_SELECT);
}

/// The silent request ends the wait for the solicited confirm that a mandatory broadcast asked
/// for, so the late confirm doesn't clear the broadcast, and the next response still reports it
/// and asks for a confirm. Catches a malformed no-response request in the unsolicited confirm
/// wait that leaves the expected solicited confirm in place
#[test]
fn malformed_no_response_request_in_the_unsolicited_confirm_wait_ends_the_wait_for_a_solicited_confirm(
) {
    let mut outstation = TestOutstation::new(get_default_unsolicited_config());
    let mut harness = outstation.begin();
    enter_unsolicited_confirm_wait(&mut harness);
    broadcast(&mut harness, BroadcastConfirmMode::Mandatory, 0);
    harness.check_events(&[BROADCAST_PROCESSED]);

    let iin1 = iin1::RESTART | iin1::BROADCAST;
    harness.test_request_response(&record_current_time(1), &solicited(1, true, iin1, 0));

    harness.test_request_no_response(&malformed_no_response(2));

    harness.send_and_process(&confirm(1));
    harness.expect_nothing_sent();
    harness.check_events(&[Event::UnexpectedConfirm(false, 1)]);

    harness.test_request_response(&record_current_time(3), &solicited(3, true, iin1, 0));
    harness.send_and_process(&confirm(3));
    harness.expect_nothing_sent();
    harness.check_no_events();

    probe(&mut harness, 4, iin1::RESTART);
}

/// The silent request, and its repeat, discard the READ deferred in the unsolicited confirm wait,
/// so the confirm that ends the wait answers no READ. Catches a malformed no-response request that
/// leaves the deferred READ in place
#[test]
fn malformed_no_response_request_in_the_unsolicited_confirm_wait_discards_the_deferred_read() {
    let mut outstation = TestOutstation::new(get_default_unsolicited_config());
    let mut harness = outstation.begin();
    enter_unsolicited_confirm_wait(&mut harness);

    harness.test_request_no_response(&read_class_0(1));
    for _ in 0..2 {
        harness.test_request_no_response(&malformed_no_response(2));
    }

    harness.send_and_process(&unsolicited_confirm(0));
    harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
    harness.expect_nothing_sent();

    probe(&mut harness, 3, iin1::RESTART);
}

/// the stored octets, not the IIN the outstation has now
#[test]
fn repeated_non_read_in_idle_or_the_unsolicited_confirm_wait_gets_the_stored_octets() {
    in_idle_and_the_unsolicited_confirm_wait(|harness| {
        let (direct_operate, direct_operate_response) = direct_operate(0, false, iin1::RESTART);
        harness.test_request_response(&direct_operate, &direct_operate_response);
        harness.check_events(&operated(OperateType::DirectOperate));

        // a class 1 event sets IIN1.1 in the responses that follow
        harness.transaction(add_binary_event);

        harness.test_request_response(&direct_operate, &direct_operate_response);
        harness.check_no_events();

        probe(harness, 1, iin1::RESTART | iin1::CLASS_1);
    });
}

/// The malformed request is the last request, so its repeat gets the stored octets too. Catches a
/// repeat whose objects don't parse answered anew, with the IIN the outstation has now
#[test]
fn repeated_malformed_non_read_in_idle_or_the_unsolicited_confirm_wait_gets_the_stored_octets() {
    in_idle_and_the_unsolicited_confirm_wait(|harness| {
        let response = empty_response(4, iin2::PARAMETER_ERROR);
        harness.test_request_response(&malformed_write(4), &response);

        // a class 1 event sets IIN1.1 in the responses that follow
        harness.transaction(add_binary_event);

        harness.test_request_response(&malformed_write(4), &response);
        harness.check_no_events();

        probe(harness, 5, iin1::RESTART | iin1::CLASS_1);
    });
}

/// A broadcast with the last request's octets and sequence isn't a repeat of it. Catches the repeat
/// check made before the broadcast check
#[test]
fn broadcast_of_the_last_request_is_processed_as_a_broadcast() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    probe(&mut harness, 0, iin1::RESTART);

    broadcast(&mut harness, BroadcastConfirmMode::NotRequired, 0);
    harness.check_events(&[BROADCAST_PROCESSED]);

    probe(&mut harness, 1, iin1::RESTART | iin1::BROADCAST);
}

/// a mandatory broadcast makes every response ask for a confirm, so the solicited confirm wait
/// follows non-read requests
#[test]
fn malformed_request_in_the_solicited_confirm_wait_ends_it_and_replaces_the_repeat_history() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    broadcast(&mut harness, BroadcastConfirmMode::Mandatory, 0);
    harness.check_events(&[BROADCAST_PROCESSED]);

    let (direct_operate, direct_operate_response) =
        direct_operate(3, true, iin1::RESTART | iin1::BROADCAST);
    harness.test_request_response(&direct_operate, &direct_operate_response);
    harness.check_events(&operated(OperateType::DirectOperate));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(3)]);

    let malformed_response = solicited(
        4,
        true,
        iin1::RESTART | iin1::BROADCAST,
        iin2::PARAMETER_ERROR,
    );
    harness.test_request_response(&malformed(4), &malformed_response);
    harness.check_events(&[
        Event::SolicitedConfirmWaitNewRequest,
        Event::EnterSolicitedConfirmWait(4),
    ]);

    // the repeat ends the wait and waits again for the same response
    harness.test_request_response(&malformed(4), &malformed_response);
    harness.check_events(&[
        Event::SolicitedConfirmWaitNewRequest,
        Event::EnterSolicitedConfirmWait(4),
    ]);

    // the DIRECT_OPERATE isn't a repeat any more
    harness.test_request_response(&direct_operate, &direct_operate_response);
    harness.check_events(&[Event::SolicitedConfirmWaitNewRequest]);
    harness.check_events(&operated(OperateType::DirectOperate));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(3)]);

    harness.confirm_solicited(3, 0..0, empty_buffer_state());
    probe(&mut harness, 5, iin1::RESTART);
}

/// The IIN2.0 reply carries the mandatory broadcast's CON, but the outstation doesn't wait for its
/// confirm, and the request isn't the last request
#[test]
fn unknown_function_in_the_solicited_confirm_wait_ends_it_and_keeps_the_repeat_history() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    broadcast(&mut harness, BroadcastConfirmMode::Mandatory, 0);
    harness.check_events(&[BROADCAST_PROCESSED]);

    let (direct_operate, direct_operate_response) =
        direct_operate(0, true, iin1::RESTART | iin1::BROADCAST);
    harness.test_request_response(&direct_operate, &direct_operate_response);
    harness.check_events(&operated(OperateType::DirectOperate));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.test_request_response(
        &unknown_function(1),
        &solicited(
            1,
            true,
            iin1::RESTART | iin1::BROADCAST,
            iin2::NO_FUNC_CODE_SUPPORT,
        ),
    );
    harness.check_events(&[Event::SolicitedConfirmWaitNewRequest]);

    // idle ignores the confirm of the IIN2.0 reply
    harness.send_and_process(&confirm(1));
    harness.expect_nothing_sent();
    harness.check_events(&[Event::UnexpectedConfirm(false, 1)]);

    harness.test_request_response(&direct_operate, &direct_operate_response);
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.confirm_solicited(0, 0..0, empty_buffer_state());
    probe(&mut harness, 2, iin1::RESTART);
}

#[test]
fn repeated_non_read_in_the_solicited_confirm_wait_ends_it_and_waits_again() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    broadcast(&mut harness, BroadcastConfirmMode::Mandatory, 0);
    harness.check_events(&[BROADCAST_PROCESSED]);

    let (direct_operate, direct_operate_response) =
        direct_operate(0, true, iin1::RESTART | iin1::BROADCAST);
    harness.test_request_response(&direct_operate, &direct_operate_response);
    harness.check_events(&operated(OperateType::DirectOperate));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.test_request_response(&direct_operate, &direct_operate_response);
    harness.check_events(&[
        Event::SolicitedConfirmWaitNewRequest,
        Event::EnterSolicitedConfirmWait(0),
    ]);

    harness.confirm_solicited(0, 0..0, empty_buffer_state());
    probe(&mut harness, 1, iin1::RESTART);
}

/// the repeat gets the status of the original, without a selection, and isn't operated
#[test]
fn repeated_operate_without_a_selection_in_idle_gets_the_same_status() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    let operate = g41v2_control(FunctionCode::Operate, 0, 7);
    let response = control_response(false, 0, iin1::RESTART, status::NO_SELECT);

    harness.test_request_response(&operate, &response);
    harness.test_request_response(&operate, &response);
}

#[test]
fn fragment_that_is_not_a_request_in_the_solicited_confirm_wait_continues_the_wait() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    enter_solicited_confirm_wait(&mut harness);

    // FIR = 0
    harness.send_and_process(&[0x40, 0x01, 60, 2, 0x06]);
    harness.expect_nothing_sent();
    harness.check_no_events();

    harness.confirm_solicited(0, 0..1, empty_buffer_state());
}

// ---------- broadcasts ----------
// mandatory broadcasts reported by the requests the session property doesn't model

#[test]
fn unknown_function_reply_in_idle_reports_a_mandatory_broadcast_without_waiting_for_its_confirm() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    broadcast(&mut harness, BroadcastConfirmMode::Mandatory, 0);
    harness.check_events(&[BROADCAST_PROCESSED]);

    harness.test_request_response(
        &unknown_function(1),
        &solicited(
            1,
            true,
            iin1::RESTART | iin1::BROADCAST,
            iin2::NO_FUNC_CODE_SUPPORT,
        ),
    );

    // idle ignores the confirm, so the broadcast is still reported
    harness.send_and_process(&confirm(1));
    harness.expect_nothing_sent();
    harness.check_events(&[Event::UnexpectedConfirm(false, 1)]);

    harness.test_request_response(
        &record_current_time(2),
        &solicited(2, true, iin1::RESTART | iin1::BROADCAST, 0),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(2)]);
    harness.confirm_solicited(2, 0..0, empty_buffer_state());
    probe(&mut harness, 3, iin1::RESTART);
}

#[test]
fn malformed_request_in_idle_reports_a_mandatory_broadcast_and_waits_for_its_confirm() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    broadcast(&mut harness, BroadcastConfirmMode::Mandatory, 0);
    harness.check_events(&[BROADCAST_PROCESSED]);

    harness.test_request_response(
        &malformed(1),
        &solicited(
            1,
            true,
            iin1::RESTART | iin1::BROADCAST,
            iin2::PARAMETER_ERROR,
        ),
    );
    harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);
    harness.confirm_solicited(1, 0..0, empty_buffer_state());
    probe(&mut harness, 2, iin1::RESTART);
}

/// A malformed WRITE is answered at once, and a malformed READ is held until the confirm ends the
/// wait; either answer reports the broadcast and asks for a confirm, which clears it. Catches a
/// held malformed READ answered without the broadcast
#[test]
fn malformed_request_in_the_unsolicited_confirm_wait_reports_a_mandatory_broadcast() {
    for held in [false, true] {
        named_case(if held { "READ" } else { "WRITE" }, || {
            let mut outstation = TestOutstation::new(get_default_unsolicited_config());
            let mut harness = outstation.begin();
            enter_unsolicited_confirm_wait(&mut harness);
            broadcast(&mut harness, BroadcastConfirmMode::Mandatory, 0);
            harness.check_events(&[BROADCAST_PROCESSED]);

            let response = solicited(
                1,
                true,
                iin1::RESTART | iin1::BROADCAST,
                iin2::PARAMETER_ERROR,
            );
            if held {
                harness.test_request_no_response(&malformed(1));
                harness.send_and_process(&unsolicited_confirm(0));
                harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
                harness.expect_response(&response);
                harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);
                harness.confirm_solicited(1, 0..0, empty_buffer_state());
            } else {
                harness.test_request_response(&malformed_write(1), &response);
                harness.send_and_process(&confirm(1));
                harness.expect_nothing_sent();
                harness.check_no_events();
            }

            probe(&mut harness, 2, iin1::RESTART);
        });
    }
}

/// A broadcast between a request and its repeat doesn't change what the repeat matches, and its
/// IIN1.0 is left for the next new request's response, which asks for a confirm only if the
/// broadcast required one
#[test]
fn repeated_non_read_in_idle_after_a_broadcast_leaves_the_broadcast_iin_for_the_next_response() {
    let cases = [
        (BroadcastConfirmMode::Optional, false),
        (BroadcastConfirmMode::NotRequired, false),
        (BroadcastConfirmMode::Mandatory, true),
    ];

    for (mode, con) in cases {
        named_case(format!("{mode:?}"), || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();

            let (direct_operate, direct_operate_response) = direct_operate(0, false, iin1::RESTART);
            harness.test_request_response(&direct_operate, &direct_operate_response);
            harness.check_events(&operated(OperateType::DirectOperate));

            broadcast(&mut harness, mode, 2);
            harness.check_events(&[BROADCAST_PROCESSED]);

            // a repeat, so not operated again, and answered with the stored octets
            harness.test_request_response(&direct_operate, &direct_operate_response);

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

/// the repeat after the confirm timeout sends the response again and waits for its confirm, whose
/// arrival ends the broadcast's IIN1.0 and its confirm requirement
#[test]
fn repeated_non_read_in_idle_whose_response_asked_for_a_confirm_waits_for_it_again() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    broadcast(&mut harness, BroadcastConfirmMode::Mandatory, 1);
    harness.check_events(&[BROADCAST_PROCESSED]);

    let (direct_operate, direct_operate_response) =
        direct_operate(0, true, iin1::RESTART | iin1::BROADCAST);
    harness.test_request_response(&direct_operate, &direct_operate_response);
    harness.check_events(&operated(OperateType::DirectOperate));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness.advance_to_next_deadline();
    harness.check_events(&[Event::SolicitedConfirmTimeout(0)]);

    harness.test_request_response(&direct_operate, &direct_operate_response);
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.confirm_solicited(0, 0..0, empty_buffer_state());
    probe(&mut harness, 1, iin1::RESTART);
}

// ---------- confirms ----------

#[test]
fn confirms_in_idle_are_ignored_and_keep_the_repeat_history() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    let (direct_operate, direct_operate_response) = direct_operate(0, false, iin1::RESTART);
    harness.test_request_response(&direct_operate, &direct_operate_response);
    harness.check_events(&operated(OperateType::DirectOperate));

    for (uns, seq) in [(false, 0), (true, 0), (false, 1)] {
        let request = if uns {
            unsolicited_confirm(seq)
        } else {
            confirm(seq)
        };
        harness.send_and_process(&request);
        harness.expect_nothing_sent();
        harness.check_events(&[Event::UnexpectedConfirm(uns, seq)]);
    }

    // a repeat, so not operated again
    harness.test_request_response(&direct_operate, &direct_operate_response);
}

/// The IIN2.0 reply reports a mandatory broadcast during the unsolicited confirm wait, but it
/// isn't the response to a valid request, so its confirm doesn't clear the broadcast
#[test]
fn solicited_confirm_of_an_unknown_function_reply_in_the_unsolicited_confirm_wait_does_not_clear_a_reported_broadcast(
) {
    let mut outstation = TestOutstation::new(get_default_unsolicited_config());
    let mut harness = outstation.begin();
    enter_unsolicited_confirm_wait(&mut harness);
    broadcast(&mut harness, BroadcastConfirmMode::Mandatory, 0);
    harness.check_events(&[BROADCAST_PROCESSED]);

    harness.test_request_response(
        &unknown_function(1),
        &solicited(
            1,
            true,
            iin1::RESTART | iin1::BROADCAST,
            iin2::NO_FUNC_CODE_SUPPORT,
        ),
    );

    harness.send_and_process(&confirm(1));
    harness.expect_nothing_sent();
    harness.check_events(&[Event::UnexpectedConfirm(false, 1)]);

    // still reported, and the confirm of the response that reports it now clears it
    harness.test_request_response(
        &record_current_time(2),
        &solicited(2, true, iin1::RESTART | iin1::BROADCAST, 0),
    );
    harness.send_and_process(&confirm(2));
    harness.expect_nothing_sent();
    harness.check_no_events();

    probe(&mut harness, 3, iin1::RESTART);
}

// ---------- SELECT and OPERATE ----------

/// a SELECT whose response asks for a confirm, because of a mandatory broadcast
fn select_in_the_solicited_confirm_wait(harness: &mut CoreHarness) {
    broadcast(harness, BroadcastConfirmMode::Mandatory, 0);
    harness.check_events(&[BROADCAST_PROCESSED]);
    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 0, 7),
        &control_response(true, 0, iin1::RESTART | iin1::BROADCAST, 0),
    );
    harness.check_events(&selected());
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
}

#[test]
fn operate_in_the_solicited_confirm_wait_uses_the_selection() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    select_in_the_solicited_confirm_wait(&mut harness);

    harness.test_request_response(
        &g41v2_control(FunctionCode::Operate, 1, 7),
        &control_response(true, 1, iin1::RESTART | iin1::BROADCAST, 0),
    );
    harness.check_events(&[Event::SolicitedConfirmWaitNewRequest]);
    harness.check_events(&operated(OperateType::SelectBeforeOperate));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);
    harness.confirm_solicited(1, 0..0, empty_buffer_state());
}

#[test]
fn select_retry_in_the_solicited_confirm_wait_keeps_the_selection() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    select_in_the_solicited_confirm_wait(&mut harness);

    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 0, 7),
        &control_response(true, 0, iin1::RESTART | iin1::BROADCAST, 0),
    );
    harness.check_events(&[
        Event::SolicitedConfirmWaitNewRequest,
        Event::EnterSolicitedConfirmWait(0),
    ]);

    harness.test_request_response(
        &g41v2_control(FunctionCode::Operate, 1, 7),
        &control_response(true, 1, iin1::RESTART | iin1::BROADCAST, 0),
    );
    harness.check_events(&[Event::SolicitedConfirmWaitNewRequest]);
    harness.check_events(&operated(OperateType::SelectBeforeOperate));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);
}

/// Table 4-9: a SELECT with the selection's sequence number but other objects is discarded, so it
/// doesn't end the confirm wait either
#[test]
fn discarded_select_in_the_solicited_confirm_wait_continues_the_wait_and_keeps_the_selection() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    select_in_the_solicited_confirm_wait(&mut harness);

    harness.send_and_process(&g41v2_control(FunctionCode::Select, 0, 8));
    harness.expect_nothing_sent();
    harness.check_no_events();

    harness.confirm_solicited(0, 0..0, empty_buffer_state());

    harness.test_request_response(
        &g41v2_control(FunctionCode::Operate, 1, 7),
        &control_response(false, 1, iin1::RESTART, 0),
    );
    harness.check_events(&operated(OperateType::SelectBeforeOperate));
}

#[test]
fn discarded_select_and_confirms_in_the_unsolicited_confirm_wait_keep_the_selection() {
    let mut outstation = TestOutstation::new(get_default_unsolicited_config());
    let mut harness = outstation.begin();
    enter_unsolicited_confirm_wait(&mut harness);

    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 0, 7),
        &control_response(false, 0, iin1::RESTART, 0),
    );
    harness.check_events(&selected());

    let discarded: [(Vec<u8>, &[Event]); 3] = [
        (g41v2_control(FunctionCode::Select, 0, 8), &[]),
        (confirm(0).to_vec(), &[Event::UnexpectedConfirm(false, 0)]),
        (
            unsolicited_confirm(5).to_vec(),
            &[Event::UnexpectedConfirm(true, 5)],
        ),
    ];
    for (request, events) in discarded {
        harness.send_and_process(&request);
        harness.expect_nothing_sent();
        harness.check_events(events);
        harness.check_no_events();
    }

    harness.test_request_response(
        &g41v2_control(FunctionCode::Operate, 1, 7),
        &control_response(false, 1, iin1::RESTART, 0),
    );
    harness.check_events(&operated(OperateType::SelectBeforeOperate));
}

/// a SELECT of g41v2 at index 7 with `seq` whose response asks for no confirm
fn select(harness: &mut CoreHarness, seq: u8) {
    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, seq, 7),
        &control_response(false, seq, iin1::RESTART, 0),
    );
    harness.check_events(&selected());
}

/// the OPERATE that matches [`select`] with `seq`, answered with `status`
fn operate(harness: &mut CoreHarness, seq: u8, status: u8) {
    harness.test_request_response(
        &g41v2_control(FunctionCode::Operate, seq, 7),
        &control_response(false, seq, iin1::RESTART, status),
    );
}

/// Table 4-9: the master's CONFIRM of an unsolicited response isn't a request, so it doesn't end
/// the selection (#501)
#[test]
fn unsolicited_confirm_between_select_and_operate_keeps_the_selection() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();

    select(&mut harness, 1);
    harness.send_unsolicited_event();
    harness.confirm_unsolicited(1, 0..1, empty_buffer_state());

    operate(&mut harness, 2, status::SUCCESS);
    harness.check_events(&operated(OperateType::SelectBeforeOperate));
}

#[test]
fn select_retry_in_the_unsolicited_confirm_wait_keeps_the_selection() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();
    harness.send_unsolicited_event();

    select(&mut harness, 1);

    // the retry of the SELECT repeats its response and keeps the selection
    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 1, 7),
        &control_response(false, 1, iin1::RESTART, 0),
    );

    operate(&mut harness, 2, status::SUCCESS);
    harness.check_events(&operated(OperateType::SelectBeforeOperate));
}

/// a deferred READ ends the selection, and a retry of the SELECT after it repeats the SELECT's
/// response without selecting again
#[test]
fn select_retry_after_a_deferred_read_in_the_unsolicited_confirm_wait_does_not_restore_the_selection(
) {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();

    select(&mut harness, 1);
    harness.send_unsolicited_event();

    // a READ that is deferred
    harness.send_and_process(&read_class_0(5));
    harness.expect_nothing_sent();

    // the retry of the SELECT repeats its response
    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 1, 7),
        &control_response(false, 1, iin1::RESTART, 0),
    );

    operate(&mut harness, 2, status::NO_SELECT);
}

// ---------- READs during the confirm waits ----------

/// Table 6-1 row 25: only the last READ is answered, whatever its objects (TB2015-002a rule 16).
/// The READ it replaces would report binary input 0, and the last reports nothing. Catches a
/// malformed READ answered at once, a READ that keeps the headers of the READ held before it, and
/// a READ after a malformed one that leaves the malformed one's error in its answer
#[test]
fn read_in_the_unsolicited_confirm_wait_replaces_the_held_read() {
    // g1v2 of binary input 0, with a 1-byte start and stop
    let binary_0 = [0xC1, 0x01, 1, 2, 0x00, 0x00, 0x00];
    // g1v99, which isn't an object, all objects
    let unknown_object = [0xC2, 0x01, 1, 99, 0x06];
    /// (case, the READs, and the IIN2 of the answer to the last one)
    type Row<'a> = (&'a str, [&'a [u8]; 2], u8);
    let cases: [Row; 4] = [
        ("valid, then valid", [&binary_0, &read_class_1(2)], 0),
        (
            "valid, then cut short",
            [&binary_0, &malformed(2)],
            iin2::PARAMETER_ERROR,
        ),
        (
            "valid, then an unknown object",
            [&binary_0, &unknown_object],
            iin2::OBJECT_UNKNOWN,
        ),
        (
            "cut short, then valid",
            [&malformed(1), &read_class_1(2)],
            0,
        ),
    ];
    for (case, reads, iin2) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_unsolicited_config());
            let mut harness = outstation.begin();
            enter_unsolicited_confirm_wait(&mut harness);
            harness.transaction(|db| {
                db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
            });

            for read in reads {
                harness.test_request_no_response(read);
            }

            harness.send_and_process(&unsolicited_confirm(0));
            harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
            harness.expect_response(&empty_response(2, iin2));
            probe(&mut harness, 3, iin1::RESTART);
        });
    }
}

/// Table 6-1 rows 26-29: a request that isn't a READ discards the deferred READ
#[test]
fn requests_in_the_unsolicited_confirm_wait_discard_the_deferred_read() {
    let direct_operate = g41v2_control(FunctionCode::DirectOperate, 0, 7);
    // (case, the request, its response)
    let cases: [(&str, &[u8], Vec<u8>); 4] = [
        (
            "DELAY_MEASURE",
            &delay_measure(2),
            with_objects(empty_response(2, 0), &g52v2(0)),
        ),
        (
            "malformed WRITE",
            &malformed_write(2),
            empty_response(2, iin2::PARAMETER_ERROR).to_vec(),
        ),
        (
            "unknown function",
            &unknown_function(2),
            empty_response(2, iin2::NO_FUNC_CODE_SUPPORT).to_vec(),
        ),
        (
            "the repeat of the DIRECT_OPERATE",
            &direct_operate,
            control_response(false, 0, iin1::RESTART, 0),
        ),
    ];

    for (case, request, expected) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_unsolicited_config());
            let mut harness = outstation.begin();
            enter_unsolicited_confirm_wait(&mut harness);

            harness.test_request_response(
                &direct_operate,
                &control_response(false, 0, iin1::RESTART, 0),
            );
            harness.check_events(&operated(OperateType::DirectOperate));

            harness.send_and_process(&read_class_0(1));
            harness.expect_nothing_sent();

            harness.test_request_response(request, &expected);

            // the confirm that ends the wait answers no READ
            harness.send_and_process(&unsolicited_confirm(0));
            harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
            probe(&mut harness, 3, iin1::RESTART);
        });
    }
}

/// DISABLE_UNSOLICITED of every class ends the retries, but a READ deferred after it is still
/// answered when the wait times out, with the event the unsolicited response carried: catches a
/// deferred READ dropped once no class is enabled
#[test]
fn read_after_disable_unsolicited_in_the_unsolicited_confirm_wait_is_answered_at_its_timeout() {
    let mut outstation =
        TestOutstation::with_database(get_default_unsolicited_config(), default_database());
    let mut harness = outstation.begin_unsolicited();
    harness.send_unsolicited_event();

    harness.test_request_response(&disable_unsolicited(0, [true; 3]), &empty_response(0, 0));

    // deferred until the wait times out, without a retry
    harness.send_and_process(&read_class_1(1));
    harness.expect_nothing_sent();
    harness.advance_to_next_deadline();
    harness.expect_response(&g2v1_response(1, iin1::RESTART, 0, 0..1));
    harness.check_events(&[
        Event::UnsolicitedConfirmTimeout(1, false),
        Event::EnterSolicitedConfirmWait(1),
    ]);

    // the event is cleared once the master confirms the response that delivered it
    harness.confirm_solicited(1, 0..1, empty_buffer_state());
    harness.test_request_response(&read_class_1(2), &empty_response(2, 0));
}

#[test]
fn disable_unsolicited_in_the_unsolicited_confirm_wait_is_the_last_request() {
    let mut outstation = TestOutstation::new(get_default_unsolicited_config());
    let mut harness = outstation.begin();
    enter_unsolicited_confirm_wait(&mut harness);

    harness.send_and_process(&read_class_0(1));
    harness.expect_nothing_sent();

    let disable = disable_unsolicited(2, [true; 3]);
    harness.test_request_response(&disable, &empty_response(2, 0));

    // the wait goes on, and the repeat gets the same response
    harness.test_request_response(&disable, &empty_response(2, 0));

    // and the deferred READ is gone
    harness.send_and_process(&unsolicited_confirm(0));
    harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
    probe(&mut harness, 3, iin1::RESTART);
}

// ---------- on_request_from_idle ----------

/// requests and confirms in idle are reported, but not a request with an unknown function code
#[test]
fn requests_and_confirms_in_idle_are_reported_to_the_information_callback() {
    /// (case, the request, its response or nothing, its callbacks)
    type Row<'a> = (&'a str, &'a [u8], &'a [u8], &'a [Event]);
    let cases: [Row; 6] = [
        (
            "READ",
            &read_class_0(0),
            &empty_response(0, 0),
            &[from_idle(FunctionCode::Read, 0)],
        ),
        (
            "RECORD_CURRENT_TIME",
            &record_current_time(0),
            &empty_response(0, 0),
            &[from_idle(FunctionCode::RecordCurrentTime, 0)],
        ),
        (
            "malformed READ",
            &malformed(0),
            &empty_response(0, iin2::PARAMETER_ERROR),
            &[from_idle(FunctionCode::Read, 0)],
        ),
        (
            "solicited confirm",
            &confirm(0),
            &[],
            &[Event::UnexpectedConfirm(false, 0)],
        ),
        (
            "unsolicited confirm",
            &unsolicited_confirm(0),
            &[],
            &[Event::UnexpectedConfirm(true, 0)],
        ),
        (
            "unknown function",
            &unknown_function(0),
            &empty_response(0, iin2::NO_FUNC_CODE_SUPPORT),
            &[],
        ),
    ];

    for (case, request, response, events) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.record_requests_from_idle();
            harness.send_and_process(request);
            if !response.is_empty() {
                harness.expect_response(response);
            }
            harness.check_events(events);
        });
    }
}

#[test]
fn discarded_select_in_idle_is_not_reported_to_the_information_callback() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.record_requests_from_idle();

    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 0, 7),
        &control_response(false, 0, iin1::RESTART, 0),
    );
    harness.check_events(&[from_idle(FunctionCode::Select, 0)]);
    harness.check_events(&selected());

    // discarded: no response and no callback
    harness.send_and_process(&g41v2_control(FunctionCode::Select, 0, 8));
}

/// the request that ends the solicited confirm wait is reported once the session is back in idle
#[test]
fn request_retained_from_the_solicited_confirm_wait_is_reported_to_the_information_callback() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.record_requests_from_idle();

    harness.transaction(add_binary_event);
    let expected = g2v1_response(0, iin1::RESTART, 0, 0..1);
    harness.test_request_response(&read_class_1(0), &expected);
    harness.check_events(&[
        from_idle(FunctionCode::Read, 0),
        Event::EnterSolicitedConfirmWait(0),
    ]);

    harness.test_request_response(
        &record_current_time(1),
        &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
    );
    harness.check_events(&[
        Event::SolicitedConfirmWaitNewRequest,
        from_idle(FunctionCode::RecordCurrentTime, 1),
    ]);
}

/// the request that ends the solicited confirm wait is noticed in the wait's span, and handled in
/// the station's span alone, as in idle. Catches handling the whole request in the span of the
/// wait it ended, as the outstation did when it chose one span for an input before processing
/// it, and handling it in the station's span entered within the wait's, which a filter on the
/// wait's span still matches
#[cfg(all(feature = "std", feature = "tracing"))]
#[test]
fn request_that_ends_the_solicited_confirm_wait_is_handled_in_the_station_span() {
    tracking_spans(|| {
        let mut outstation = TestOutstation::new(get_default_config());
        let mut harness = outstation.begin();
        enter_solicited_confirm_wait(&mut harness);
        harness.record_requests_from_idle();

        harness.test_request_response(
            &record_current_time(1),
            &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
        );
        harness.check_events(&[
            Event::SolicitedConfirmWaitNewRequest,
            Event::InSpan(InSpan {
                name: "SolConfirmWait",
                entered: 1,
            }),
            from_idle(FunctionCode::RecordCurrentTime, 1),
            Event::InSpan(InSpan {
                name: "Outstation",
                entered: 1,
            }),
        ]);
    });
}

/// neither the requests in the unsolicited confirm wait nor the deferred READ are reported
#[test]
fn requests_in_the_unsolicited_confirm_wait_are_not_reported_to_the_information_callback() {
    let mut outstation = TestOutstation::new(get_default_unsolicited_config());
    let mut harness = outstation.begin();
    harness.record_requests_from_idle();
    enter_unsolicited_confirm_wait(&mut harness);

    harness.test_request_response(&record_current_time(1), &empty_response(1, 0));
    harness.send_and_process(&read_class_0(2));
    harness.expect_nothing_sent();
    harness.check_no_events();
    harness.send_and_process(&confirm(1));
    harness.check_events(&[Event::UnexpectedConfirm(false, 1)]);

    harness.send_and_process(&unsolicited_confirm(0));
    harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
    harness.expect_response(&empty_response(2, 0));
    harness.check_no_events();

    harness.test_request_response(&record_current_time(3), &empty_response(3, 0));
    harness.check_events(&[from_idle(FunctionCode::RecordCurrentTime, 3)]);
}

// ---------- link activity ----------

const KEEP_ALIVE_PERIOD: Duration = Duration::from_secs(7);
const ACTIVITY_AT: Duration = Duration::from_secs(4);

/// catches a link status request due a keep-alive period after the start, not after the request
#[test]
fn requests_in_idle_postpone_the_link_status_request() {
    // (case, the request, its response or nothing, its callbacks)
    type Row<'a> = (&'a str, &'a [u8], &'a [u8], &'a [Event]);
    let cases: [Row; 2] = [
        (
            "confirm",
            &confirm(0),
            &[],
            &[Event::UnexpectedConfirm(false, 0)],
        ),
        (
            "RECORD_CURRENT_TIME",
            &record_current_time(0),
            &empty_response(0, 0),
            &[],
        ),
    ];
    for (case, request, response, events) in cases {
        named_case(case, || {
            let mut outstation =
                TestOutstation::new(with_keep_alive(get_default_config(), KEEP_ALIVE_PERIOD));
            let mut harness = outstation.begin();
            harness.advance(ACTIVITY_AT);
            harness.send_and_process(request);
            harness.check_events(events);
            if !response.is_empty() {
                harness.expect_response(response);
            }

            harness.advance_to_next_deadline();
            harness.expect_link_status_request();
            assert_eq!(harness.elapsed(), ACTIVITY_AT + KEEP_ALIVE_PERIOD);
        });
    }
}

#[test]
fn fragments_in_the_solicited_confirm_wait_postpone_the_link_status_request() {
    // (case, the fragment, its callback if any)
    let cases: [(&str, &[u8], Option<Event>); 3] = [
        ("not a valid request", &[0xC1], None),
        (
            "confirm of another sequence number",
            &confirm(1),
            Some(Event::WrongSolicitedConfirmSeq(0, 1)),
        ),
        (
            "unsolicited confirm",
            &unsolicited_confirm(0),
            Some(Event::UnexpectedConfirm(true, 0)),
        ),
    ];
    for (case, fragment, event) in cases {
        named_case(case, || {
            let mut outstation =
                TestOutstation::new(with_keep_alive(get_default_config(), KEEP_ALIVE_PERIOD));
            let mut harness = outstation.begin();
            enter_solicited_confirm_wait(&mut harness);
            harness.advance(ACTIVITY_AT);
            harness.send_and_process(fragment);
            if let Some(event) = event {
                harness.check_events(&[event]);
            }

            harness.advance_to_next_deadline();
            harness.check_events(&[Event::SolicitedConfirmTimeout(0)]);
            harness.advance_to_next_deadline();
            harness.expect_link_status_request();
            assert_eq!(harness.elapsed(), ACTIVITY_AT + KEEP_ALIVE_PERIOD);
        });
    }
}

/// The null unsolicited response is sent again at 5, 10 and 15 seconds, and the link status
/// request is only checked between the waits: due at 11 seconds, it's sent after the wait that
/// ends at 15, not the one that ends at 10. Also catches an `advance` that moves the clock straight
/// to its target: the outstation would see one confirm timeout instead of three, and send one retry
/// before the link status request
#[test]
fn requests_in_the_unsolicited_confirm_wait_postpone_the_link_status_request() {
    // (case, the fragment, which gets no response, its callbacks)
    let cases: [(&str, &[u8], &[Event]); 3] = [
        (
            "unsolicited confirm of another sequence number",
            &unsolicited_confirm(1),
            &[Event::UnexpectedConfirm(true, 1)],
        ),
        (
            "solicited confirm",
            &confirm(0),
            &[Event::UnexpectedConfirm(false, 0)],
        ),
        ("too short for a request header", &[0xC0], &[]),
    ];
    for (case, fragment, events) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(with_keep_alive(
                get_default_unsolicited_config(),
                KEEP_ALIVE_PERIOD,
            ));
            let mut harness = outstation.begin();
            enter_unsolicited_confirm_wait(&mut harness);

            harness.advance(ACTIVITY_AT);
            harness.send_and_process(fragment);
            harness.check_events(events);
            harness.advance(Duration::from_secs(11));

            harness.expect_response(&null_unsolicited(1));
            harness.expect_response(&null_unsolicited(2));
            harness.expect_link_status_request();
            harness.expect_response(&null_unsolicited(3));
            harness.check_events(&[
                Event::UnsolicitedConfirmTimeout(0, false),
                Event::EnterUnsolicitedConfirmWait(1),
                Event::UnsolicitedConfirmTimeout(1, false),
                Event::EnterUnsolicitedConfirmWait(2),
                Event::UnsolicitedConfirmTimeout(2, false),
                Event::EnterUnsolicitedConfirmWait(3),
            ]);
        });
    }
}

// ---------- requests that end the solicited confirm wait while an unsolicited response is due ----------

/// a class 2 event at binary input `index`
fn add_class_2_event(db: &mut Database, index: u16) {
    db.add(
        index,
        Some(EventClass::Class2),
        BinaryInputConfig::default(),
    );
    db.update(
        index,
        &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
        UpdateOptions::default(),
    );
}

/// the unsolicited response with sequence 1 and the class 2 event at index 1
fn class_2_unsolicited(iin1: u8) -> Vec<u8> {
    unsolicited(1, iin1, &g2v1_events(1..2))
}

/// A session of `outstation`, configured for unsolicited responses without keep-alives, with
/// unsolicited responses enabled for class 2 only, and a READ of a class 1 event whose response
/// waits for its confirm (sequence 1). A class 2 event then makes an unsolicited response due.
/// Requests from idle are recorded from here on
fn solicited_confirm_wait_with_unsolicited_due(outstation: &mut TestOutstation) -> CoreHarness<'_> {
    let mut harness = outstation.begin();
    harness.confirm_null_unsolicited();
    harness.test_request_response(ENABLE_UNSOLICITED_CLASS_2_SEQ_0, &empty_response(0, 0));
    harness.transaction(add_binary_event);
    harness.test_request_response(&read_class_1(1), &g2v1_response(1, iin1::RESTART, 0, 0..1));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);

    harness.transaction(|db| add_class_2_event(db, 1));
    harness.record_requests_from_idle();
    harness
}

/// longer than the confirm timeout and the unsolicited retry delay
const SILENCE: Duration = Duration::from_secs(60);

/// A request with the next sequence number (Table 6-1 row 15), or with the same one but other
/// contents (row 18), ends the wait for the READ's confirm and is answered, as a request from idle,
/// before the due unsolicited response. A request with an unknown function code isn't reported as
/// a request from idle
#[test]
fn new_request_in_the_solicited_confirm_wait_is_answered_before_a_due_unsolicited_response() {
    struct Case {
        name: &'static str,
        request: Vec<u8>,
        seq: u8,
        iin2: u8,
        /// the function reported as a request from idle, if any
        reported: Option<FunctionCode>,
    }
    let cases = [
        Case {
            name: "READ, next sequence number",
            request: read_class_3(2).to_vec(),
            seq: 2,
            iin2: 0,
            reported: Some(FunctionCode::Read),
        },
        Case {
            name: "READ, same sequence number",
            request: read_class_3(1).to_vec(),
            seq: 1,
            iin2: 0,
            reported: Some(FunctionCode::Read),
        },
        Case {
            name: "RECORD_CURRENT_TIME, next sequence number",
            request: record_current_time(2).to_vec(),
            seq: 2,
            iin2: 0,
            reported: Some(FunctionCode::RecordCurrentTime),
        },
        Case {
            name: "RECORD_CURRENT_TIME, same sequence number",
            request: record_current_time(1).to_vec(),
            seq: 1,
            iin2: 0,
            reported: Some(FunctionCode::RecordCurrentTime),
        },
        Case {
            name: "unknown function",
            request: unknown_function(2).to_vec(),
            seq: 2,
            iin2: iin2::NO_FUNC_CODE_SUPPORT,
            reported: None,
        },
        Case {
            name: "malformed READ",
            request: malformed(2).to_vec(),
            seq: 2,
            iin2: iin2::PARAMETER_ERROR,
            reported: Some(FunctionCode::Read),
        },
    ];

    for Case {
        name,
        request,
        seq,
        iin2,
        reported,
    } in cases
    {
        named_case(name, || {
            let mut outstation =
                TestOutstation::new(without_keep_alive(get_default_unsolicited_config()));
            let mut harness = solicited_confirm_wait_with_unsolicited_due(&mut outstation);

            harness.test_request_response(
                &request,
                &solicited(
                    seq,
                    false,
                    iin1::RESTART | iin1::CLASS_1 | iin1::CLASS_2,
                    iin2,
                ),
            );
            harness.expect_response(&class_2_unsolicited(iin1::RESTART | iin1::CLASS_1));
            harness.check_events(&[Event::SolicitedConfirmWaitNewRequest]);
            if let Some(function) = reported {
                harness.check_events(&[from_idle(function, seq)]);
            }
            harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

            // which clears the class 2 event and leaves the class 1 event
            harness.confirm_unsolicited(1, 1..2, class_1_binaries(1));
            harness.expect_silence_for(SILENCE);
        });
    }
}

#[test]
fn disable_unsolicited_in_the_solicited_confirm_wait_is_processed_before_a_due_unsolicited_response(
) {
    let mut outstation = TestOutstation::new(without_keep_alive(get_default_unsolicited_config()));
    let mut harness = solicited_confirm_wait_with_unsolicited_due(&mut outstation);

    harness.test_request_response(
        &disable_unsolicited(2, [false, true, false]),
        &solicited(2, false, iin1::RESTART | iin1::CLASS_1 | iin1::CLASS_2, 0),
    );
    harness.check_events(&[
        Event::SolicitedConfirmWaitNewRequest,
        from_idle(FunctionCode::DisableUnsolicited, 2),
    ]);

    // the class 2 event is never reported unsolicited
    harness.expect_silence_for(SILENCE);
    harness.test_request_response(
        &record_current_time(3),
        &solicited(3, false, iin1::RESTART | iin1::CLASS_1 | iin1::CLASS_2, 0),
    );
    harness.check_events(&[from_idle(FunctionCode::RecordCurrentTime, 3)]);
}

/// Two READs in a row, each answered with the class 1 event and waiting for its confirm. The
/// unsolicited response follows once the last wait ends
#[test]
fn reads_in_the_solicited_confirm_wait_are_answered_before_a_due_unsolicited_response() {
    let mut outstation = TestOutstation::new(without_keep_alive(get_default_unsolicited_config()));
    let mut harness = solicited_confirm_wait_with_unsolicited_due(&mut outstation);

    for seq in [2, 3] {
        harness.test_request_response(
            &read_class_1(seq),
            &g2v1_response(seq, iin1::RESTART | iin1::CLASS_2, 0, 0..1),
        );
        harness.check_events(&[
            Event::SolicitedConfirmWaitNewRequest,
            from_idle(FunctionCode::Read, seq),
            Event::EnterSolicitedConfirmWait(seq),
        ]);
    }

    harness.confirm_solicited(
        3,
        0..1,
        buffer_state(1, EventClass::Class2, PointType::BinaryInput),
    );
    harness.expect_response(&class_2_unsolicited(iin1::RESTART));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

    harness.confirm_unsolicited(1, 1..2, empty_buffer_state());
    harness.expect_silence_for(SILENCE);
}

#[test]
fn broadcast_disable_unsolicited_in_the_solicited_confirm_wait_is_processed_before_a_due_unsolicited_response(
) {
    let mut outstation = TestOutstation::new(without_keep_alive(get_default_unsolicited_config()));
    let mut harness = solicited_confirm_wait_with_unsolicited_due(&mut outstation);

    harness.send_broadcast(
        BroadcastConfirmMode::NotRequired,
        &disable_unsolicited(2, [false, true, false]),
    );
    harness.check_events(&[
        Event::SolicitedConfirmWaitNewRequest,
        from_idle(FunctionCode::DisableUnsolicited, 2),
        Event::BroadcastReceived(FunctionCode::DisableUnsolicited, BroadcastAction::Processed),
    ]);

    // the class 2 event is never reported unsolicited
    harness.expect_silence_for(SILENCE);
    harness.test_request_response(
        &record_current_time(3),
        &solicited(
            3,
            false,
            iin1::RESTART | iin1::BROADCAST | iin1::CLASS_1 | iin1::CLASS_2,
            0,
        ),
    );
    harness.check_events(&[from_idle(FunctionCode::RecordCurrentTime, 3)]);
}

/// The solicited confirm wait of a deferred READ ends, and the session returns to idle, where it
/// answers the new request before the due unsolicited response
#[test]
fn request_in_the_solicited_confirm_wait_of_a_deferred_read_is_answered_before_a_due_unsolicited_response(
) {
    let mut outstation = TestOutstation::new(without_keep_alive(get_default_unsolicited_config()));
    let mut harness = outstation.begin();
    harness.confirm_null_unsolicited();
    harness.test_request_response(ENABLE_UNSOLICITED_CLASS_2_SEQ_0, &empty_response(0, 0));
    harness.transaction(|db| {
        add_binary_event(db);
        add_class_2_event(db, 1);
    });
    harness.expect_response(&class_2_unsolicited(iin1::RESTART | iin1::CLASS_1));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

    harness.send_and_process(&read_class_1(1));
    harness.expect_nothing_sent();
    harness.confirm_unsolicited(1, 1..2, class_1_binaries(1));
    harness.expect_response(&g2v1_response(1, iin1::RESTART, 0, 0..1));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);

    harness.transaction(|db| add_class_2_event(db, 2));
    harness.record_requests_from_idle();

    harness.test_request_response(
        &record_current_time(2),
        &solicited(2, false, iin1::RESTART | iin1::CLASS_1 | iin1::CLASS_2, 0),
    );
    harness.expect_response(&unsolicited(
        2,
        iin1::RESTART | iin1::CLASS_1,
        &g2v1_events(2..3),
    ));
    harness.check_events(&[
        Event::SolicitedConfirmWaitNewRequest,
        from_idle(FunctionCode::RecordCurrentTime, 2),
        Event::EnterUnsolicitedConfirmWait(2),
    ]);
}
