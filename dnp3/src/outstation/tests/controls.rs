// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::time::Duration;

use crate::app::control::{CommandStatus, ControlCode};
use crate::app::variations::{Group12Var1, Group41Var2, Group41Var3, Group41Var4};
use crate::app::{BufferSize, FunctionCode};
use crate::decode::DecodeLevel;
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::config::OutstationConfig;
use crate::outstation::tests::harness::core_harness::{new_harness, new_harness_for_broadcast};
use crate::outstation::tests::harness::link::{from_master, LinkHarness, MASTER};
use crate::outstation::tests::harness::*;
use crate::outstation::traits::{BroadcastAction, OperateType};
use crate::util::test_support::{named_case, watchdog};

#[test]
fn performs_direct_operate() {
    let mut harness = new_harness(get_default_config());

    harness.test_request_response(
        &g41v2_control(FunctionCode::DirectOperate, 0, 7),
        &g41v2_response(0, status::SUCCESS),
    );

    harness.check_events(&operated(OperateType::DirectOperate));
}

#[test]
fn performs_direct_operate_no_ack() {
    let mut harness = new_harness(get_default_config());

    harness.send_and_process(&g41v2_control(FunctionCode::DirectOperateNoResponse, 0, 7));

    harness.check_events(&operated(OperateType::DirectOperateNoAck));
}

#[test]
fn performs_direct_operate_no_ack_via_broadcast() {
    let mut harness =
        new_harness_for_broadcast(get_default_config(), BroadcastConfirmMode::Mandatory);

    harness.send_and_process(&g41v2_control(FunctionCode::DirectOperateNoResponse, 0, 7));

    harness.check_events(&operated(OperateType::DirectOperateNoAck));
    harness.check_events(&[Event::BroadcastReceived(
        FunctionCode::DirectOperateNoResponse,
        BroadcastAction::Processed,
    )]);
}

#[test]
fn broadcast_is_ignored_by_default() {
    let mut harness = new_harness_for_broadcast(
        get_library_default_config(),
        BroadcastConfirmMode::Mandatory,
    );

    harness.send_and_process(&g41v2_control(FunctionCode::DirectOperateNoResponse, 0, 7));

    harness.check_events(&[Event::BroadcastReceived(
        FunctionCode::DirectOperateNoResponse,
        BroadcastAction::IgnoredByConfiguration,
    )]);
}

/// The selection is timed from when the application answers the SELECT, not from when it arrived
#[test]
fn select_timeout_starts_when_a_slow_select_completes() {
    let mut harness = new_harness(get_default_config());
    let select_timeout = Duration::from(get_default_config().select_timeout);
    harness.application_data.lock().unwrap().control_delay = Some(select_timeout * 2);

    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 0, 7),
        &g41v2_response(0, status::SUCCESS),
    );
    harness.check_events(&selected());

    harness.application_data.lock().unwrap().control_delay = None;
    harness.test_request_response(
        &g41v2_control(FunctionCode::Operate, 1, 7),
        &g41v2_response(1, status::SUCCESS),
    );
    harness.check_events(&operated(OperateType::SelectBeforeOperate));
}

/// The repeat of a DIRECT_OPERATE that arrives while the application is still operating waits for
/// it, then gets the same response without operating again
///
/// This runs on the Tokio driver, since the repeat has to arrive while the operate callback is
/// suspended: the driver reads it only after writing the first response
#[tokio::test(start_paused = true)]
async fn repeated_direct_operate_during_a_slow_operate_operates_once() {
    watchdog(async {
        let mut harness = LinkHarness::new(get_default_config(), DecodeLevel::nothing());
        harness.application_data.lock().unwrap().control_delay = Some(Duration::from_secs(1));
        let request = from_master(&g41v2_control(FunctionCode::DirectOperate, 0, 7));
        let response = g41v2_response(0, status::SUCCESS);

        harness.send(&request).await;
        harness.io.read(&request);
        harness.expect_response(MASTER, &response).await;
        assert_eq!(
            harness.io.next_event().await,
            sfio_tokio_mock_io::Event::Read
        );
        harness.expect_response(MASTER, &response).await;

        harness.check_events(&operated(OperateType::DirectOperate));
        harness.expect_nothing();
    })
    .await;
}

// an echo of this many g41v2 controls (8 + 4 * 61 bytes) exactly fills the response buffer
const MAX_CONTROLS_IN_RESPONSE: u8 = 61;
const RESPONSE_BUFFER_SIZE: usize = 252;

fn config_with_small_response_buffer() -> OutstationConfig {
    let mut config = get_default_config();
    config.solicited_buffer_size = BufferSize::new(RESPONSE_BUFFER_SIZE).unwrap();
    config
}

// g41v2 with a 1-byte count and index, value 513 at indices 0 to count - 1, status SUCCESS
fn counted_g41v2_request(seq: u8, function: FunctionCode, count: u8) -> Vec<u8> {
    let mut request = vec![0xC0 | seq, function.as_u8(), 41, 2, 0x17, count];
    for index in 0..count {
        request.extend_from_slice(&[index, 0x01, 0x02, 0x00]);
    }
    request
}

// response with restart IIN that echoes counted_g41v2_request with every status set to `status`
fn counted_g41v2_response(seq: u8, count: u8, status: u8) -> Vec<u8> {
    let mut response = with_objects(empty_response(seq, 0), &[41, 2, 0x17, count]);
    for index in 0..count {
        response.extend_from_slice(&[index, 0x01, 0x02, status]);
    }
    response
}

fn g41v2_select_events(count: u8) -> Vec<Event> {
    let mut events = vec![Event::BeginControls];
    for index in 0..count {
        events.push(Event::Select(Control::G41V2(
            Group41Var2::new(513),
            index.into(),
        )));
    }
    events.push(Event::EndControls);
    events
}

fn g41v2_operate_events(count: u8, operate_type: OperateType) -> Vec<Event> {
    let mut events = vec![Event::BeginControls];
    for index in 0..count {
        events.push(Event::Operate(
            Control::G41V2(Group41Var2::new(513), index.into()),
            operate_type,
        ));
    }
    events.push(Event::EndControls);
    events
}

#[test]
fn direct_operate_whose_response_fits_exactly_operates() {
    let mut harness = new_harness(config_with_small_response_buffer());

    harness.test_request_response(
        &counted_g41v2_request(0, FunctionCode::DirectOperate, MAX_CONTROLS_IN_RESPONSE),
        &counted_g41v2_response(0, MAX_CONTROLS_IN_RESPONSE, status::SUCCESS),
    );

    harness.check_events(&g41v2_operate_events(
        MAX_CONTROLS_IN_RESPONSE,
        OperateType::DirectOperate,
    ));
}

#[test]
fn select_and_operate_whose_responses_fit_exactly_operate() {
    let mut harness = new_harness(config_with_small_response_buffer());

    harness.test_request_response(
        &counted_g41v2_request(0, FunctionCode::Select, MAX_CONTROLS_IN_RESPONSE),
        &counted_g41v2_response(0, MAX_CONTROLS_IN_RESPONSE, status::SUCCESS),
    );
    harness.check_events(&g41v2_select_events(MAX_CONTROLS_IN_RESPONSE));

    harness.test_request_response(
        &counted_g41v2_request(1, FunctionCode::Operate, MAX_CONTROLS_IN_RESPONSE),
        &counted_g41v2_response(1, MAX_CONTROLS_IN_RESPONSE, status::SUCCESS),
    );
    harness.check_events(&g41v2_operate_events(
        MAX_CONTROLS_IN_RESPONSE,
        OperateType::SelectBeforeOperate,
    ));
}

#[test]
fn control_request_with_a_non_control_object_gets_object_unknown() {
    let mut harness = new_harness(get_default_config());

    // g41v2 at index 7, then g2v1 at index 0 with flags ONLINE
    let mut request = g41v2_control(FunctionCode::DirectOperate, 0, 7);
    request.extend_from_slice(&[2, 1, 0x17, 0x01, 0x00, 0x01]);

    // no objects in the response
    harness.test_request_response(&request, &empty_response(0, iin2::OBJECT_UNKNOWN));
}

#[test]
fn direct_operate_whose_headers_fit_alone_but_not_together_is_rejected_without_operating() {
    let mut harness = new_harness(config_with_small_response_buffer());

    // g41v2 with a 1-byte count and index, then g41v2 with a 2-byte count and index, 30
    // controls each: either header's echo fits on its own, but not both
    let mut request = counted_g41v2_request(0, FunctionCode::DirectOperate, 30);
    request.extend_from_slice(&[41, 2, 0x28, 30, 0x00]);
    for index in 30..60u8 {
        request.extend_from_slice(&[index, 0x00, 0x01, 0x02, 0x00]);
    }

    harness.test_request_response(&request, &empty_response(0, iin2::PARAMETER_ERROR));
}

#[test]
fn control_whose_response_does_not_fit_is_rejected_without_a_callback() {
    // (case, whether a SELECT of a different control comes first, the request's function)
    let cases = [
        ("DIRECT_OPERATE", false, FunctionCode::DirectOperate),
        ("SELECT", false, FunctionCode::Select),
        ("OPERATE without a SELECT", false, FunctionCode::Operate),
        (
            "OPERATE after a different SELECT",
            true,
            FunctionCode::Operate,
        ),
    ];

    for (case, select_first, function) in cases {
        named_case(case, || {
            let mut harness = new_harness(config_with_small_response_buffer());

            let mut seq = 0;
            if select_first {
                harness.test_request_response(
                    &g41v2_control(FunctionCode::Select, seq, 7),
                    &g41v2_response(seq, status::SUCCESS),
                );
                harness.check_events(&selected());
                seq = 1;
            }

            harness.test_request_response(
                &counted_g41v2_request(seq, function, MAX_CONTROLS_IN_RESPONSE + 1),
                &empty_response(seq, iin2::PARAMETER_ERROR),
            );
        });
    }
}

#[test]
fn direct_operate_no_ack_operates_without_a_response_even_if_it_would_not_fit() {
    let mut harness = new_harness(config_with_small_response_buffer());

    harness.send_and_process(&counted_g41v2_request(
        0,
        FunctionCode::DirectOperateNoResponse,
        MAX_CONTROLS_IN_RESPONSE + 1,
    ));

    harness.check_events(&g41v2_operate_events(
        MAX_CONTROLS_IN_RESPONSE + 1,
        OperateType::DirectOperateNoAck,
    ));
}

// 65,535 g41v2 controls (2-byte count and index), then 11 more (1-byte count and index): more
// controls than a u16 counts
fn request_with_65546_controls(seq: u8, function: FunctionCode) -> Vec<u8> {
    let mut request = vec![0xC0 | seq, function.as_u8(), 41, 2, 0x28];
    request.extend_from_slice(&u16::MAX.to_le_bytes());
    for index in 0..u16::MAX {
        request.extend_from_slice(&index.to_le_bytes());
        request.extend_from_slice(&[0x01, 0x02, 0x00]);
    }
    request.extend_from_slice(&[41, 2, 0x17, 11]);
    for index in 0..11u8 {
        request.extend_from_slice(&[index, 0x01, 0x02, 0x00]);
    }
    request
}

#[test]
fn control_limits_hold_past_65535_controls_in_a_request() {
    // (max_controls_per_request, how many of the 65,546 controls operate)
    let cases = [(Some(10), 10), (Some(u16::MAX), 65535), (None, 65546)];

    for (limit, operates) in cases {
        named_case(format!("limit {limit:?}"), || {
            let mut config = get_default_config();
            config.rx_buffer_size = BufferSize::new(400_000).unwrap();
            config.max_controls_per_request = limit;
            let mut harness = new_harness(config);

            harness.send_and_process(&request_with_65546_controls(
                0,
                FunctionCode::DirectOperateNoResponse,
            ));

            assert_eq!(harness.next_event(), Event::BeginControls);
            let mut count = 0;
            loop {
                match harness.next_event() {
                    Event::Operate(_, OperateType::DirectOperateNoAck) => count += 1,
                    Event::EndControls => break,
                    x => panic!("unexpected event: {x:?}"),
                }
            }
            assert_eq!(count, operates);
        });
    }
}

#[test]
fn control_limit_holds_past_65535_controls_in_a_select_or_direct_operate() {
    for function in [FunctionCode::Select, FunctionCode::DirectOperate] {
        let mut config = get_default_config();
        config.rx_buffer_size = BufferSize::new(400_000).unwrap();
        config.solicited_buffer_size = BufferSize::new(400_000).unwrap();
        config.max_controls_per_request = Some(10);
        let mut harness = new_harness(config);

        harness.send_and_process(&request_with_65546_controls(0, function));
        harness.expect_write();

        assert_eq!(harness.next_event(), Event::BeginControls);
        let mut count = 0;
        loop {
            match harness.next_event() {
                Event::Select(_) | Event::Operate(_, OperateType::DirectOperate) => count += 1,
                Event::EndControls => break,
                x => panic!("unexpected event: {x:?}"),
            }
        }
        assert_eq!(count, 10, "{function:?}");
    }
}

// Which requests end or keep a selection is in select_operate_model.rs, apart from a broadcast,
// which that model doesn't send

#[test]
fn broadcast_direct_operate_no_ack_ends_the_selection() {
    let mut harness = new_harness(get_default_config());
    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 0, 7),
        &g41v2_response(0, status::SUCCESS),
    );
    harness.check_events(&selected());
    harness.set_broadcast(Some(BroadcastConfirmMode::Optional));
    harness.send_and_process(&counted_g41v2_request(
        5,
        FunctionCode::DirectOperateNoResponse,
        1,
    ));
    harness.set_broadcast(None);
    harness.expect_no_response();
    harness.check_events(&g41v2_operate_events(1, OperateType::DirectOperateNoAck));
    harness.check_events(&[Event::BroadcastReceived(
        FunctionCode::DirectOperateNoResponse,
        BroadcastAction::Processed,
    )]);
    harness.test_request_response(
        &g41v2_control(FunctionCode::Operate, 1, 7),
        &with_objects(
            solicited(1, false, iin1::RESTART | iin1::BROADCAST, 0),
            &g41v2_object(7, status::NO_SELECT),
        ),
    );
}

// select, seq == 0, g12v1 count == 1, index == 7, status == SUCCESS. Bytes 8 to 15 (the CROB's
// count, on time and most of its off time) were solved by inverting xxh64 so that the whole request
// hashes to 0, which the outstation must treat like any other request hash
const SELECT_SEQ0_G12V1_HASH_ZERO: &[u8] = &[
    0xC0, 0x03, 12, 1, 0x17, 0x01, 0x07, 0x01, 0x15, 0x6E, 0x9A, 0xA5, 0x7B, 0xA4, 0xFE, 0xCB,
    0x00, 0x00,
];
const OPERATE_SEQ1_G12V1: &[u8] = &[
    0xC1, 0x04, 12, 1, 0x17, 0x01, 0x07, 0x01, 0x15, 0x6E, 0x9A, 0xA5, 0x7B, 0xA4, 0xFE, 0xCB,
    0x00, 0x00,
];

fn g12v1_index_7() -> Control {
    Control::G12V1(
        Group12Var1 {
            code: ControlCode::from(0x01),
            count: 0x15,
            on_time: 0x7BA5_9A6E,
            off_time: 0x00CB_FEA4,
            status: CommandStatus::Success,
        },
        7,
    )
}

fn g12v1_response(seq: u8) -> Vec<u8> {
    with_objects(empty_response(seq, 0), &SELECT_SEQ0_G12V1_HASH_ZERO[2..])
}

#[test]
fn select_whose_request_hashes_to_zero_can_be_retried_and_operated() {
    assert_eq!(xxhash_rust::xxh64::xxh64(SELECT_SEQ0_G12V1_HASH_ZERO, 0), 0);

    let mut harness = new_harness(get_default_config());
    harness.test_request_response(SELECT_SEQ0_G12V1_HASH_ZERO, &g12v1_response(0));
    harness.check_events(&[
        Event::BeginControls,
        Event::Select(g12v1_index_7()),
        Event::EndControls,
    ]);

    // the retry repeats the response and keeps the selection
    harness.test_request_response(SELECT_SEQ0_G12V1_HASH_ZERO, &g12v1_response(0));
    harness.check_no_events();

    harness.test_request_response(OPERATE_SEQ1_G12V1, &g12v1_response(1));
    harness.check_events(&[
        Event::BeginControls,
        Event::Operate(g12v1_index_7(), OperateType::SelectBeforeOperate),
        Event::EndControls,
    ]);
}

const NON_FINITE: [(f32, f64); 3] = [
    (f32::NAN, f64::NAN),
    (f32::INFINITY, f64::INFINITY),
    (f32::NEG_INFINITY, f64::NEG_INFINITY),
];

/// g41v2 513 at index 7, then g41v3 `f32` at index 8 and g41v4 `f64` at index 9, with
/// `statuses` in that order
fn analog_controls(values: (f32, f64), statuses: [u8; 3]) -> Vec<u8> {
    let (single, double) = values;
    let [g41v2, g41v3, g41v4] = statuses;
    let mut objects = g41v2_object(7, g41v2).to_vec();
    objects.extend([41, 3, 0x17, 0x01, 0x08]);
    objects.extend(single.to_le_bytes());
    objects.push(g41v3);
    objects.extend([41, 4, 0x17, 0x01, 0x09]);
    objects.extend(double.to_le_bytes());
    objects.push(g41v4);
    objects
}

fn analog_control_request(seq: u8, function: FunctionCode, values: (f32, f64)) -> Vec<u8> {
    with_objects(
        [0xC0 | seq, function.as_u8()],
        &analog_controls(values, [status::SUCCESS; 3]),
    )
}

fn analog_control_response(seq: u8, iin2: u8, values: (f32, f64), statuses: [u8; 3]) -> Vec<u8> {
    with_objects(
        empty_response(seq, iin2),
        &analog_controls(values, statuses),
    )
}

#[test]
fn direct_operate_answers_non_finite_analog_values_with_not_supported() {
    for values in NON_FINITE {
        let mut harness = new_harness(get_default_config());

        // IIN2.2 because the first failure is NOT_SUPPORTED
        harness.test_request_response(
            &analog_control_request(0, FunctionCode::DirectOperate, values),
            &analog_control_response(
                0,
                iin2::PARAMETER_ERROR,
                values,
                [
                    status::SUCCESS,
                    status::NOT_SUPPORTED,
                    status::NOT_SUPPORTED,
                ],
            ),
        );

        harness.check_events(&operated(OperateType::DirectOperate));
    }
}

#[test]
fn select_answers_non_finite_analog_values_with_not_supported() {
    for values in NON_FINITE {
        let mut harness = new_harness(get_default_config());

        harness.test_request_response(
            &analog_control_request(0, FunctionCode::Select, values),
            &analog_control_response(
                0,
                iin2::PARAMETER_ERROR,
                values,
                [
                    status::SUCCESS,
                    status::NOT_SUPPORTED,
                    status::NOT_SUPPORTED,
                ],
            ),
        );

        harness.check_events(&selected());
        harness.check_no_events();

        // the failed SELECT selects nothing, so the OPERATE can't reach the handler either
        harness.test_request_response(
            &analog_control_request(1, FunctionCode::Operate, values),
            &analog_control_response(1, 0, values, [status::NO_SELECT; 3]),
        );
    }
}

#[test]
fn direct_operate_no_ack_does_not_pass_non_finite_analog_values_to_the_handler() {
    for values in NON_FINITE {
        let mut harness = new_harness(get_default_config());

        harness.send_and_process(&analog_control_request(
            0,
            FunctionCode::DirectOperateNoResponse,
            values,
        ));

        harness.check_events(&operated(OperateType::DirectOperateNoAck));
    }
}

#[test]
fn direct_operate_passes_the_largest_finite_analog_values_to_the_handler() {
    let values = (f32::MAX, f64::MAX);
    let mut harness = new_harness(get_default_config());

    harness.test_request_response(
        &analog_control_request(0, FunctionCode::DirectOperate, values),
        &analog_control_response(0, 0, values, [status::SUCCESS; 3]),
    );

    harness.check_events(&[
        Event::BeginControls,
        Event::Operate(G41V2_INDEX_7, OperateType::DirectOperate),
        Event::Operate(
            Control::G41V3(Group41Var3::new(f32::MAX), 8),
            OperateType::DirectOperate,
        ),
        Event::Operate(
            Control::G41V4(Group41Var4::new(f64::MAX), 9),
            OperateType::DirectOperate,
        ),
        Event::EndControls,
    ]);
}

#[test]
fn control_limit_applies_before_the_analog_value_check() {
    // the limit, the statuses of g41v2, g41v3 and g41v4, and the IIN2 of the response
    let cases = [
        // the non-finite g41v3 is within the limit, the g41v4 isn't
        (
            2,
            [status::SUCCESS, status::NOT_SUPPORTED, status::TOO_MANY_OPS],
            iin2::PARAMETER_ERROR,
        ),
        // both are past the limit, so the first failure is TOO_MANY_OPS, without IIN2.2
        (
            1,
            [status::SUCCESS, status::TOO_MANY_OPS, status::TOO_MANY_OPS],
            0,
        ),
    ];

    for (limit, statuses, iin2) in cases {
        for values in NON_FINITE {
            for function in [FunctionCode::Select, FunctionCode::DirectOperate] {
                let mut config = get_default_config();
                config.max_controls_per_request = Some(limit);
                let mut harness = new_harness(config);

                harness.test_request_response(
                    &analog_control_request(0, function, values),
                    &analog_control_response(0, iin2, values, statuses),
                );

                let control = match function {
                    FunctionCode::Select => Event::Select(G41V2_INDEX_7),
                    _ => Event::Operate(G41V2_INDEX_7, OperateType::DirectOperate),
                };
                harness.check_events(&[Event::BeginControls, control, Event::EndControls]);
            }
        }
    }
}
