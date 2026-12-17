// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What the functions an outstation accepts in a broadcast request do, what each reports to the
//! application (what a direct copy of the request would be told), and the broadcasts it discards.
//! A broadcast never gets a response, but a broadcast request sets IIN1.0 in the next one. When
//! IIN1.0 ends, broadcasts in the confirm waits and broadcast ENABLE and DISABLE_UNSOLICITED are
//! checked by the session property in `session_model.rs`, and the action each broadcast reports
//! and its effects by the property in `broadcast_model.rs`.

use core::time::Duration;

use crate::app::FreezeInterval;
use crate::app::{FunctionCode, Timestamp};
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::EventClass;
use crate::outstation::tests::harness::*;
use crate::outstation::traits::{BroadcastAction, OperateType};
use crate::outstation::{FreezeType, PointIndices};
use crate::util::test_support::named_case;

struct Case {
    name: &'static str,
    config: fn() -> OutstationConfig,
    /// the broadcast address the request is sent to
    mode: BroadcastConfirmMode,
    request: &'static [u8],
    /// the callbacks, ending with `broadcast_received` if the outstation knows the function
    events: &'static [Event],
    /// IIN1 of the next response, besides IIN1.0
    iin1: u8,
}

const fn processed(function: FunctionCode) -> Event {
    Event::BroadcastReceived(function, BroadcastAction::Processed)
}

const fn refused(function: FunctionCode) -> Event {
    Event::BroadcastReceived(function, BroadcastAction::Refused)
}

/// The harness configuration with broadcast support disabled
fn broadcast_disabled() -> OutstationConfig {
    get_default_config().process_broadcast(false)
}

/// DIRECT_OPERATE_NO_ACK of g41v2 513 at index 7, with sequence 0
const DIRECT_OPERATE_NO_ACK: &[u8] = &[0xC0, 0x06, 41, 2, 0x17, 0x01, 0x07, 0x01, 0x02, 0x00];

/// DIRECT_OPERATE_NO_ACK of g41v2 513 at index 7, then of binary input 0, with sequence 0
const DIRECT_OPERATE_NO_ACK_OF_A_CONTROL_AND_A_BINARY_INPUT: &[u8] = &[
    0xC0, 0x06, 41, 2, 0x17, 0x01, 0x07, 0x01, 0x02, 0x00, 1, 1, 0x00, 0, 0, 0x00,
];

/// ASSIGN_CLASS of all binary inputs to class 2, with sequence 0
const ASSIGN_CLASS_2_TO_ALL_BINARY_INPUTS: &[u8] = &[0xC0, 0x16, 60, 3, 0x06, 1, 0, 0x06];

/// a function code the outstation doesn't know, with sequence 0
const CASES: &[Case] = &[
    Case {
        name: "WRITE of the absolute time",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[
            0xC0, 0x02, 50, 1, 0x07, 1, 0xC0, 0x24, 0x0E, 0xDA, 0x77, 0x01,
        ],
        events: &[
            Event::WriteAbsoluteTime(Timestamp::new(0x0177_DA0E_24C0)),
            processed(FunctionCode::Write),
        ],
        iin1: iin1::RESTART,
    },
    Case {
        name: "WRITE of IIN1.7 = 0, which clears the restart IIN",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x02, 80, 1, 0x00, 7, 7, 0x00],
        events: &[Event::ClearRestartIIN, processed(FunctionCode::Write)],
        iin1: 0,
    },
    // catches a broadcast reported processed whatever its headers did, and a refused header
    // that stops the WRITE: the bits of each are cleared or refused independently
    Case {
        name: "WRITE of binary input 0, which a WRITE doesn't support",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x02, 1, 1, 0x00, 0, 0, 0x00],
        events: &[refused(FunctionCode::Write)],
        iin1: iin1::RESTART,
    },
    Case {
        name: "WRITE of binary input 0, then of IIN1.7 = 0, which clears the restart IIN",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x02, 1, 1, 0x00, 0, 0, 0x00, 80, 1, 0x00, 7, 7, 0x00],
        events: &[Event::ClearRestartIIN, refused(FunctionCode::Write)],
        iin1: 0,
    },
    // any variation of an output command group is known only to ASSIGN_CLASS: catches g12v0
    // recognized in a WRITE, which refuses that header alone and clears the restart IIN
    Case {
        name: "WRITE of all binary output commands, then of IIN1.7 = 0, which fails to parse",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x02, 12, 0, 0x06, 80, 1, 0x00, 7, 7, 0x00],
        events: &[Event::BroadcastReceived(
            FunctionCode::Write,
            BroadcastAction::BadObjectHeaders,
        )],
        iin1: iin1::RESTART,
    },
    Case {
        name: "IMMEDIATE_FREEZE_NR of all counters",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x08, 20, 0, 0x06],
        events: &[
            Event::Freeze(PointIndices::All, FreezeType::ImmediateFreeze),
            processed(FunctionCode::ImmediateFreezeNoResponse),
        ],
        iin1: iin1::RESTART,
    },
    // catches the IIN2 of the freeze dropped: a direct copy gets IIN2.1
    Case {
        name: "IMMEDIATE_FREEZE_NR of all counter events, which can't be frozen",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x08, 22, 0, 0x06],
        events: &[refused(FunctionCode::ImmediateFreezeNoResponse)],
        iin1: iin1::RESTART,
    },
    Case {
        name: "FREEZE_CLEAR_NR of counters 0 to 10",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x0A, 20, 0, 0x00, 0, 10],
        events: &[
            Event::Freeze(PointIndices::Range(0, 10), FreezeType::FreezeAndClear),
            processed(FunctionCode::FreezeClearNoResponse),
        ],
        iin1: iin1::RESTART,
    },
    Case {
        name: "FREEZE_AT_TIME_NR of all counters",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[
            0xC0, 0x0C, 50, 2, 0x07, 1, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0xAA, 0xBB, 0xCC, 0xDD,
            20, 0, 0x06,
        ],
        events: &[
            Event::Freeze(
                PointIndices::All,
                FreezeType::FreezeAtTime(FreezeInterval::PeriodicallyFreeze(
                    Timestamp::new(0xFF),
                    0xDDCC_BBAA,
                )),
            ),
            processed(FunctionCode::FreezeAtTimeNoResponse),
        ],
        iin1: iin1::RESTART,
    },
    // catches the check for object headers in a function that takes none left out of a
    // broadcast: a direct copy gets IIN2.2
    Case {
        name: "RECORD_CURRENT_TIME with a class 1 header",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x18, 60, 2, 0x06],
        events: &[refused(FunctionCode::RecordCurrentTime)],
        iin1: iin1::RESTART,
    },
    // catches PARAMETER_ERROR left out of the refusing bits: a direct copy gets IIN2.2
    Case {
        name: "FREEZE_AT_TIME_NR of all counters, without a g50v2",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x0C, 20, 0, 0x06],
        events: &[refused(FunctionCode::FreezeAtTimeNoResponse)],
        iin1: iin1::RESTART,
    },
    Case {
        name: "IMMEDIATE_FREEZE_NR whose object header is cut short",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x08, 20, 0],
        events: &[Event::BroadcastReceived(
            FunctionCode::ImmediateFreezeNoResponse,
            BroadcastAction::BadObjectHeaders,
        )],
        iin1: iin1::RESTART,
    },
    // a READ isn't processed in a broadcast either: catches checking the function before the
    // object headers, which reports an unsupported function
    Case {
        name: "READ whose object header is cut short",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x01, 20, 0],
        events: &[Event::BroadcastReceived(
            FunctionCode::Read,
            BroadcastAction::BadObjectHeaders,
        )],
        iin1: iin1::RESTART,
    },
    // catches checking the object headers before the configuration, which reports bad headers
    Case {
        name:
            "IMMEDIATE_FREEZE_NR whose object header is cut short, with broadcast support disabled",
        config: broadcast_disabled,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x08, 20, 0],
        events: &[Event::BroadcastReceived(
            FunctionCode::ImmediateFreezeNoResponse,
            BroadcastAction::IgnoredByConfiguration,
        )],
        iin1: iin1::RESTART,
    },
    Case {
        name: "DIRECT_OPERATE_NO_ACK of a g41v2",
        config: get_default_config,
        mode: BroadcastConfirmMode::Mandatory,
        request: DIRECT_OPERATE_NO_ACK,
        events: &[
            Event::BeginControls,
            Event::Operate(G41V2_INDEX_7, OperateType::DirectOperateNoAck),
            Event::EndControls,
            processed(FunctionCode::DirectOperateNoResponse),
        ],
        iin1: iin1::RESTART,
    },
    // catches the refusal that operates nothing reported processed (a direct copy gets IIN2.1),
    // and a header that isn't a control refusing only itself, which operates the control before it
    Case {
        name: "DIRECT_OPERATE_NO_ACK of a g41v2 and a binary input",
        config: get_default_config,
        mode: BroadcastConfirmMode::Mandatory,
        request: DIRECT_OPERATE_NO_ACK_OF_A_CONTROL_AND_A_BINARY_INPUT,
        events: &[refused(FunctionCode::DirectOperateNoResponse)],
        iin1: iin1::RESTART,
    },
    Case {
        name: "DIRECT_OPERATE_NO_ACK of a g41v2, with the library's default configuration",
        config: get_library_default_config,
        mode: BroadcastConfirmMode::Mandatory,
        request: DIRECT_OPERATE_NO_ACK,
        events: &[Event::BroadcastReceived(
            FunctionCode::DirectOperateNoResponse,
            BroadcastAction::IgnoredByConfiguration,
        )],
        iin1: iin1::RESTART,
    },
    // catches IIN2.0 not reported as an unsupported function, which a direct copy gets when
    // unsolicited support is disabled by configuration
    Case {
        name: "ENABLE_UNSOLICITED of class 1, with unsolicited support disabled",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x14, 60, 2, 0x06],
        events: &[Event::BroadcastReceived(
            FunctionCode::EnableUnsolicited,
            BroadcastAction::UnsupportedFunction(FunctionCode::EnableUnsolicited),
        )],
        iin1: iin1::RESTART,
    },
    Case {
        name: "DISABLE_UNSOLICITED of class 1, with unsolicited support disabled",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: &[0xC0, 0x15, 60, 2, 0x06],
        events: &[Event::BroadcastReceived(
            FunctionCode::DisableUnsolicited,
            BroadcastAction::UnsupportedFunction(FunctionCode::DisableUnsolicited),
        )],
        iin1: iin1::RESTART,
    },
    // the harness installs no points, so a direct copy gets IIN2.1: catches ASSIGN_CLASS left out
    // of the functions processed in a broadcast, which reports an unsupported function, and the
    // IIN2 of the assignment dropped, which reports it processed
    Case {
        name: "ASSIGN_CLASS of all binary inputs to class 2, with none installed",
        config: get_default_config,
        mode: BroadcastConfirmMode::NotRequired,
        request: ASSIGN_CLASS_2_TO_ALL_BINARY_INPUTS,
        events: &[refused(FunctionCode::AssignClass)],
        iin1: iin1::RESTART,
    },
    // catches the IIN2.0 response it gets when sent to the outstation's own address (#991), and a
    // discard that leaves IIN1.0 clear
    Case {
        name: "a function code the outstation doesn't know",
        config: get_default_config,
        mode: BroadcastConfirmMode::Mandatory,
        request: UNKNOWN_FUNCTION,
        events: &[],
        iin1: iin1::RESTART,
    },
];

#[test]
fn broadcast_requests_have_their_effect_without_a_response() {
    for case in CASES {
        named_case(case.name, || {
            let mut outstation = TestOutstation::new((case.config)());
            let mut harness = outstation.begin();

            harness.send_broadcast(case.mode, case.request);
            harness.check_events(case.events);

            // the next thing the outstation sends is this response, with IIN1.0, so the broadcast
            // got no response; it asks for a confirm if the broadcast required one
            let con = case.mode == BroadcastConfirmMode::Mandatory;
            harness.test_request_response(
                &record_current_time(1),
                &solicited(1, con, iin1::BROADCAST | case.iin1, 0),
            );
            if con {
                harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);
            }
        });
    }
}

/// Like a direct copy, a refused RECORD_CURRENT_TIME with an object header still records the time,
/// which a WRITE of the last recorded time then uses. Catches a broadcast refused before its
/// function runs
#[test]
fn broadcast_record_current_time_with_an_object_header_records_the_time() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    harness.send_broadcast(
        BroadcastConfirmMode::NotRequired,
        &[0xC0, 0x18, 60, 2, 0x06],
    );
    harness.check_events(&[refused(FunctionCode::RecordCurrentTime)]);

    // WRITE of one g50v3 at once, so the time written is the one sent
    harness.test_request_response(
        &[
            0xC1, 0x02, 50, 3, 0x07, 1, 0xC0, 0x24, 0x0E, 0xDA, 0x77, 0x01,
        ],
        &solicited(1, false, iin1::RESTART | iin1::BROADCAST, 0),
    );
    harness.check_events(&[Event::WriteAbsoluteTime(Timestamp::new(0x0177_DA0E_24C0))]);
}

/// A processed broadcast RECORD_CURRENT_TIME records the time it arrived, which a later WRITE of
/// the last recorded time adds to the time it writes. Catches a broadcast reported processed
/// without recording the time, which leaves the WRITE refused, and one that records it late
#[test]
fn broadcast_record_current_time_records_the_time_a_later_write_uses() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    harness.send_broadcast(BroadcastConfirmMode::NotRequired, &record_current_time(0));
    harness.check_events(&[processed(FunctionCode::RecordCurrentTime)]);

    harness.advance(Duration::from_millis(1500));
    // WRITE of one g50v3, the time the master recorded when it sent the broadcast
    harness.test_request_response(
        &[
            0xC1, 0x02, 50, 3, 0x07, 1, 0xC0, 0x24, 0x0E, 0xDA, 0x77, 0x01,
        ],
        &solicited(1, false, iin1::RESTART | iin1::BROADCAST, 0),
    );
    // 1500 ms after the time it wrote
    harness.check_events(&[Event::WriteAbsoluteTime(Timestamp::new(0x0177_DA0E_2A9C))]);
}

/// A broadcast ASSIGN_CLASS changes the class of its points in the database, then calls the
/// assignment callbacks through `end_assign_class`, then `on_broadcast` with `Processed`, and the
/// events the points generate afterwards are in the new class, which the class IIN bits of the next
/// response show. Catches ASSIGN_CLASS left out of the functions processed in a broadcast, and a
/// broadcast that reports the assignment without applying it to the database. Not in `CASES`,
/// whose outstations have no points to assign.
#[test]
fn broadcast_assign_class_changes_the_class_of_later_events() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| add_binaries(db, 1, 0));

    harness.send_broadcast(
        BroadcastConfirmMode::NotRequired,
        ASSIGN_CLASS_2_TO_ALL_BINARY_INPUTS,
    );
    let [begin, assign, end] = assigned_all_binary_inputs(Some(EventClass::Class2));
    harness.check_events(&[begin, assign, end, processed(FunctionCode::AssignClass)]);

    harness.transaction(|db| set_binary(db, 0, true));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::BROADCAST | iin1::CLASS_2, 0),
    );
}

/// With broadcast support disabled, a broadcast ASSIGN_CLASS calls only `on_broadcast`, and its
/// points stay in their class. Catches a broadcast that runs the assignment and reports it ignored
/// only afterwards, which the empty outstations of `CASES` would refuse without a change.
#[test]
fn broadcast_assign_class_with_broadcast_support_disabled_changes_nothing() {
    let mut outstation = TestOutstation::new(broadcast_disabled());
    let mut harness = outstation.begin();
    harness.transaction(|db| add_binaries(db, 1, 0));

    harness.send_broadcast(
        BroadcastConfirmMode::NotRequired,
        ASSIGN_CLASS_2_TO_ALL_BINARY_INPUTS,
    );
    harness.check_events(&[Event::BroadcastReceived(
        FunctionCode::AssignClass,
        BroadcastAction::IgnoredByConfiguration,
    )]);

    harness.transaction(|db| set_binary(db, 0, true));
    harness.test_request_response(
        &read_class_3(1),
        &solicited(1, false, iin1::RESTART | iin1::BROADCAST | iin1::CLASS_1, 0),
    );
}

// ---------- broadcasts the outstation discards ----------

/// like a broadcast request: catches a discard that returns before the selection ends
#[test]
fn broadcast_with_an_unknown_function_code_ends_the_selection() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 0, 7),
        &g41v2_response(0, status::SUCCESS),
    );
    harness.check_events(&selected());

    harness.send_broadcast(BroadcastConfirmMode::NotRequired, UNKNOWN_FUNCTION);
    harness.expect_nothing_sent();
    harness.check_no_events();

    harness.test_request_response(
        &g41v2_control(FunctionCode::Operate, 1, 7),
        &with_objects(
            solicited(1, false, iin1::RESTART | iin1::BROADCAST, 0),
            &g41v2_object(7, status::NO_SELECT),
        ),
    );
}

/// The outstation leaves the phase alone for it, so it stays in the solicited confirm wait, where a
/// request would end it. Catches a broadcast discarded only after it was handled as a new request,
/// which gives up on the confirm
#[test]
fn broadcast_with_an_unknown_function_code_in_the_solicited_confirm_wait_continues_the_wait() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(add_binary_event);
    harness.test_request_response(&read_class_1(0), &g2v1_response(0, iin1::RESTART, 0, 0..1));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.send_broadcast(BroadcastConfirmMode::NotRequired, UNKNOWN_FUNCTION);
    harness.expect_nothing_sent();
    harness.check_no_events();

    harness.confirm_solicited(0, 0..1, empty_buffer_state());
}

/// Nor does it end the unsolicited confirm wait or discard the READ deferred in it, whose response
/// reports the broadcast once the wait ends. Catches the broadcast handled as a unicast unknown
/// function is, without the response, which discards the deferred READ
#[test]
fn broadcast_with_an_unknown_function_code_in_the_unsolicited_confirm_wait_keeps_the_deferred_read()
{
    let mut outstation = TestOutstation::new(get_default_unsolicited_config());
    let mut harness = outstation.begin();
    harness.expect_response(&null_unsolicited(0));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(0)]);

    harness.send_and_process(&read_class_1(1));
    harness.expect_nothing_sent();

    harness.send_broadcast(BroadcastConfirmMode::Mandatory, UNKNOWN_FUNCTION);
    harness.expect_nothing_sent();
    harness.check_no_events();

    harness.send_and_process(&unsolicited_confirm(0));
    harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
    harness.expect_response(&solicited(1, true, iin1::BROADCAST | iin1::RESTART, 0));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(1)]);
}

/// A master never sends a CONFIRM to a broadcast address (IEEE 1815-2012 9.2.5.2.1, as replaced by
/// TB2013-002), so the null unsolicited response is still unconfirmed (#991). A CONFIRM isn't a
/// request, so it doesn't set IIN1.0 either (4.5.1): catches IIN1.0 set for every fragment sent to
/// a broadcast address
#[test]
fn broadcast_confirm_in_the_unsolicited_confirm_wait_is_discarded() {
    let mut outstation = TestOutstation::new(get_default_unsolicited_config());
    let mut harness = outstation.begin();
    harness.expect_response(&null_unsolicited(0));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(0)]);

    harness.send_broadcast(BroadcastConfirmMode::NotRequired, &unsolicited_confirm(0));
    harness.expect_nothing_sent();
    harness.check_no_events();

    harness.test_request_response(
        &record_current_time(0),
        &solicited(0, false, iin1::RESTART, 0),
    );

    harness.send_and_process(&unsolicited_confirm(0));
    harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
}

/// catches a broadcast CONFIRM discarded in the unsolicited confirm wait only: here it would clear
/// the event the response carried
#[test]
fn broadcast_confirm_in_the_solicited_confirm_wait_is_discarded() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(add_binary_event);
    harness.test_request_response(&read_class_1(0), &g2v1_response(0, iin1::RESTART, 0, 0..1));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.send_broadcast(BroadcastConfirmMode::NotRequired, &confirm(0));
    harness.expect_nothing_sent();
    harness.check_no_events();

    harness.confirm_solicited(0, 0..1, empty_buffer_state());
}

/// catches one check at the start of intake that ends the selection for every fragment sent to a
/// broadcast address
#[test]
fn broadcast_confirm_leaves_the_selection_alone() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 0, 7),
        &g41v2_response(0, status::SUCCESS),
    );
    harness.check_events(&selected());

    harness.send_broadcast(BroadcastConfirmMode::NotRequired, &confirm(0));
    harness.expect_nothing_sent();
    harness.check_no_events();

    harness.test_request_response(
        &g41v2_control(FunctionCode::Operate, 1, 7),
        &g41v2_response(1, status::SUCCESS),
    );
    harness.check_events(&operated(OperateType::SelectBeforeOperate));
}
