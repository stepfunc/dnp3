// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::util::test_support::named_case;
use core::time::Duration;

use crate::app::control::{
    CommandStatus, ControlCode, Group12Var1, Group41Var2, Group41Var3, Group41Var4, OpType,
    TripCloseCode,
};
use crate::app::{BufferSize, FunctionCode};
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::config::{ChannelConfig, OutstationConfig};
use crate::outstation::tests::harness::*;
use crate::outstation::traits::{BroadcastAction, OperateType};

/// The selection is timed from when the application answers the SELECT, not from when it arrived
#[test]
fn select_timeout_starts_when_a_slow_select_completes() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    let select_timeout = Duration::from(get_default_config().session.select_timeout);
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

// an echo of this many g41v2 controls (8 + 4 * 61 bytes) exactly fills the response buffer
const MAX_CONTROLS_IN_RESPONSE: u8 = 61;
const RESPONSE_BUFFER_SIZE: usize = 252;

fn config_with_response_buffer(size: usize) -> OutstationConfig {
    let mut config = get_default_config();
    config.session.solicited_buffer_size = BufferSize::saturating(size);
    config
}

/// g41v2 headers without controls, with a 1-byte and a 2-byte count, which an echo leaves out
const EMPTY_G41V2_COUNT8: &[u8] = &[41, 2, 0x17, 0];
const EMPTY_G41V2_COUNT16: &[u8] = &[41, 2, 0x28, 0, 0];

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
    let mut outstation = TestOutstation::new(config_with_response_buffer(RESPONSE_BUFFER_SIZE));
    let mut harness = outstation.begin();

    harness.test_request_response(
        &counted_g41v2_request(0, FunctionCode::DirectOperate, MAX_CONTROLS_IN_RESPONSE),
        &counted_g41v2_response(0, MAX_CONTROLS_IN_RESPONSE, status::SUCCESS),
    );

    harness.check_events(&g41v2_operate_events(
        MAX_CONTROLS_IN_RESPONSE,
        OperateType::DirectOperate,
    ));
}

// catches an echo that writes headers without controls, which doesn't fit then
#[test]
fn direct_operate_echo_leaves_out_headers_without_controls() {
    let mut outstation = TestOutstation::new(config_with_response_buffer(RESPONSE_BUFFER_SIZE));
    let mut harness = outstation.begin();

    let mut request =
        counted_g41v2_request(0, FunctionCode::DirectOperate, MAX_CONTROLS_IN_RESPONSE);
    request.extend_from_slice(EMPTY_G41V2_COUNT8);
    request.extend_from_slice(EMPTY_G41V2_COUNT16);
    harness.test_request_response(
        &request,
        &counted_g41v2_response(0, MAX_CONTROLS_IN_RESPONSE, status::SUCCESS),
    );

    harness.check_events(&g41v2_operate_events(
        MAX_CONTROLS_IN_RESPONSE,
        OperateType::DirectOperate,
    ));
}

#[test]
fn select_and_operate_whose_responses_fit_exactly_operate() {
    let mut outstation = TestOutstation::new(config_with_response_buffer(RESPONSE_BUFFER_SIZE));
    let mut harness = outstation.begin();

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
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    // g41v2 at index 7, then g2v1 at index 0 with flags ONLINE
    let mut request = g41v2_control(FunctionCode::DirectOperate, 0, 7);
    request.extend_from_slice(&[2, 1, 0x17, 0x01, 0x00, 0x01]);

    // no objects in the response
    harness.test_request_response(&request, &empty_response(0, iin2::OBJECT_UNKNOWN));
}

// catches the echo checked before the header types, which answers PARAMETER_ERROR
#[test]
fn control_request_with_a_non_control_object_after_controls_too_long_to_echo_gets_object_unknown() {
    let mut outstation = TestOutstation::new(config_with_response_buffer(RESPONSE_BUFFER_SIZE));
    let mut harness = outstation.begin();

    // g41v2 controls one too many to echo, then g2v1 at index 0 with flags ONLINE
    let mut request =
        counted_g41v2_request(0, FunctionCode::DirectOperate, MAX_CONTROLS_IN_RESPONSE + 1);
    request.extend_from_slice(&[2, 1, 0x17, 0x01, 0x00, 0x01]);

    harness.test_request_response(&request, &empty_response(0, iin2::OBJECT_UNKNOWN));
}

#[test]
fn direct_operate_whose_headers_fit_alone_but_not_together_is_rejected_without_operating() {
    let mut outstation = TestOutstation::new(config_with_response_buffer(RESPONSE_BUFFER_SIZE));
    let mut harness = outstation.begin();

    // g41v2 with a 1-byte count and index, then g41v2 with a 2-byte count and index, 30
    // controls each: either header's echo fits on its own, but not both
    let mut request = counted_g41v2_request(0, FunctionCode::DirectOperate, 30);
    request.extend_from_slice(&[41, 2, 0x28, 30, 0x00]);
    for index in 30..60u8 {
        request.extend_from_slice(&[index, 0x00, 0x01, 0x02, 0x00]);
    }

    harness.test_request_response(&request, &empty_response(0, iin2::PARAMETER_ERROR));
}

// with the exact fits above, catches an echo compared with the whole response buffer or with one
// byte less than its objects can take; catches controls executed before the echo is checked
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
            // the echo is one byte longer than the response's objects can be
            let config = config_with_response_buffer(RESPONSE_BUFFER_SIZE - 1);
            let mut outstation = TestOutstation::new(config);
            let mut harness = outstation.begin();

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
                &counted_g41v2_request(seq, function, MAX_CONTROLS_IN_RESPONSE),
                &empty_response(seq, iin2::PARAMETER_ERROR),
            );
        });
    }
}

/// A DIRECT_OPERATE_NO_ACK of [`MAX_CONTROLS_IN_RESPONSE`] g41v2 controls, then `empty_header`,
/// to a response buffer of `buffer_size`
struct NoAckCase {
    name: &'static str,
    buffer_size: usize,
    empty_header: &'static [u8],
    operates: bool,
}

const NO_ACK_CASES: [NoAckCase; 6] = [
    // catches an echo compared with one byte less than a response's objects can take
    NoAckCase {
        name: "echo fits exactly",
        buffer_size: RESPONSE_BUFFER_SIZE,
        empty_header: &[],
        operates: true,
    },
    // catches a no-ack whose echo isn't checked, since it has no response
    NoAckCase {
        name: "echo one byte too long",
        buffer_size: RESPONSE_BUFFER_SIZE - 1,
        empty_header: &[],
        operates: false,
    },
    // each of the next four catches an empty header of its width counted toward the echo, or
    // discounted by the other width's length
    NoAckCase {
        name: "echo fits exactly, with an empty header with a 1-byte count",
        buffer_size: RESPONSE_BUFFER_SIZE,
        empty_header: EMPTY_G41V2_COUNT8,
        operates: true,
    },
    NoAckCase {
        name: "echo one byte too long, with an empty header with a 1-byte count",
        buffer_size: RESPONSE_BUFFER_SIZE - 1,
        empty_header: EMPTY_G41V2_COUNT8,
        operates: false,
    },
    NoAckCase {
        name: "echo fits exactly, with an empty header with a 2-byte count",
        buffer_size: RESPONSE_BUFFER_SIZE,
        empty_header: EMPTY_G41V2_COUNT16,
        operates: true,
    },
    NoAckCase {
        name: "echo one byte too long, with an empty header with a 2-byte count",
        buffer_size: RESPONSE_BUFFER_SIZE - 1,
        empty_header: EMPTY_G41V2_COUNT16,
        operates: false,
    },
];

/// DIRECT_OPERATE_NO_ACK is bound by the echo it would get if it had a response, and is silent
/// either way
#[test]
fn direct_operate_no_ack_operates_only_if_its_echo_would_fit_a_response() {
    for case in NO_ACK_CASES {
        named_case(case.name, || {
            let mut outstation = TestOutstation::new(config_with_response_buffer(case.buffer_size));
            let mut harness = outstation.begin();

            let mut request = counted_g41v2_request(
                0,
                FunctionCode::DirectOperateNoResponse,
                MAX_CONTROLS_IN_RESPONSE,
            );
            request.extend_from_slice(case.empty_header);
            harness.send_and_process(&request);

            harness.expect_nothing_sent();
            if case.operates {
                harness.check_events(&g41v2_operate_events(
                    MAX_CONTROLS_IN_RESPONSE,
                    OperateType::DirectOperateNoAck,
                ));
            }
        });
    }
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

/// A request of [`request_with_65546_controls`] with a limit on the controls per request
struct LargeRequest {
    name: &'static str,
    function: FunctionCode,
    limit: Option<u16>,
    /// how many of the controls reach the handler, the first ones in the request
    admitted: usize,
}

const LARGE_REQUESTS: [LargeRequest; 5] = [
    LargeRequest {
        name: "DIRECT_OPERATE_NO_ACK, limit 10",
        function: FunctionCode::DirectOperateNoResponse,
        limit: Some(10),
        admitted: 10,
    },
    LargeRequest {
        name: "DIRECT_OPERATE_NO_ACK, limit 65,535",
        function: FunctionCode::DirectOperateNoResponse,
        limit: Some(u16::MAX),
        admitted: 65535,
    },
    LargeRequest {
        name: "DIRECT_OPERATE_NO_ACK, no limit",
        function: FunctionCode::DirectOperateNoResponse,
        limit: None,
        admitted: 65546,
    },
    LargeRequest {
        name: "SELECT, limit 10",
        function: FunctionCode::Select,
        limit: Some(10),
        admitted: 10,
    },
    LargeRequest {
        name: "DIRECT_OPERATE, limit 10",
        function: FunctionCode::DirectOperate,
        limit: Some(10),
        admitted: 10,
    },
];

/// The callback a control of g41v2 513 at `index` makes in a request with `function`
fn control_event(function: FunctionCode, index: u16) -> Event {
    let control = Control::G41V2(Group41Var2::new(513), index);
    match function {
        FunctionCode::Select => Event::Select(control),
        FunctionCode::DirectOperate => Event::Operate(control, OperateType::DirectOperate),
        _ => Event::Operate(control, OperateType::DirectOperateNoAck),
    }
}

// catches a limit counted in a u16 that wraps, so controls past the 65,535th are admitted again,
// or a control passed to the handler as another kind or at another index than the request's
#[test]
fn control_limits_hold_past_65535_controls_in_a_request() {
    for case in LARGE_REQUESTS {
        named_case(case.name, || {
            let responds = case.function != FunctionCode::DirectOperateNoResponse;
            // the echo of the controls fits a response, so only the limit stops them
            let mut config = config_with_response_buffer(400_000);
            config.session.max_controls_per_request = case.limit;
            let mut outstation = TestOutstation::new(ChannelOfOne {
                channel: ChannelConfig::default().rx_buffer_size(BufferSize::saturating(400_000)),
                outstation: config,
            });
            let mut harness = outstation.begin();

            harness.send_and_process(&request_with_65546_controls(0, case.function));
            if responds {
                harness.next_response();
            }

            // the indices of the request's two headers, in order
            let indices = (0..u16::MAX).chain(0..11).take(case.admitted);
            assert_eq!(harness.next_event(), Event::BeginControls);
            for (position, index) in indices.enumerate() {
                let expected = control_event(case.function, index);
                assert_eq!(harness.next_event(), expected, "control {position}");
            }
            assert_eq!(harness.next_event(), Event::EndControls);
        });
    }
}

// Which requests end or keep a selection is in select_operate_model.rs, apart from a broadcast,
// which that model doesn't send

// catches a broadcast, which has no response, operating controls whose echo isn't checked, and one
// reported processed although a direct copy would get IIN2.2 and nothing was operated
#[test]
fn broadcast_direct_operate_no_ack_whose_echo_would_not_fit_operates_nothing() {
    let mut outstation = TestOutstation::new(config_with_response_buffer(<BufferSize>::MIN));
    let mut harness = outstation.begin();

    // a broadcast is one frame, so its objects are at most 247 bytes: 58 g41v2 controls with a
    // 1-byte count and index, then one with a 2-byte count and index, echo in 246 bytes, one more
    // than the 245 bytes of objects the smallest response takes
    let mut request = counted_g41v2_request(0, FunctionCode::DirectOperateNoResponse, 58);
    request.extend_from_slice(&[41, 2, 0x28, 1, 0, 58, 0, 0x01, 0x02, 0x00]);
    harness.send_broadcast(BroadcastConfirmMode::NotRequired, &request);

    harness.expect_nothing_sent();
    harness.check_events(&[Event::BroadcastReceived(
        FunctionCode::DirectOperateNoResponse,
        BroadcastAction::Refused,
    )]);
}

#[test]
fn broadcast_direct_operate_no_ack_ends_the_selection() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.test_request_response(
        &g41v2_control(FunctionCode::Select, 0, 7),
        &g41v2_response(0, status::SUCCESS),
    );
    harness.check_events(&selected());
    harness.send_broadcast(
        BroadcastConfirmMode::Optional,
        &counted_g41v2_request(5, FunctionCode::DirectOperateNoResponse, 1),
    );
    harness.expect_nothing_sent();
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

    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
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

/// g12v1 controls at the indices 0, 1, 2 ..., from pairs of a control code and a status
fn crobs(controls: &[(u8, u8)]) -> Vec<u8> {
    let mut objects = vec![12, 1, 0x17, u8::try_from(controls.len()).unwrap()];
    for (index, (code, status)) in (0u8..).zip(controls) {
        objects.extend([index, *code, 1]);
        objects.extend(100u32.to_le_bytes());
        objects.extend(200u32.to_le_bytes());
        objects.push(*status);
    }
    objects
}

/// control codes with every defined operation type, and between them undefined ones and one with the
/// queue bit, each with the status that answers it
const MIXED_CONTROL_CODES: [(u8, u8); 9] = [
    (0x00, status::SUCCESS),
    (0x05, status::NOT_SUPPORTED),
    (0x41, status::SUCCESS),
    (0x45, status::NOT_SUPPORTED),
    (0x02, status::SUCCESS),
    (0x03, status::SUCCESS),
    (0x13, status::NOT_SUPPORTED),
    (0x0F, status::NOT_SUPPORTED),
    (0xA4, status::SUCCESS),
];

/// the events of a request with [`MIXED_CONTROL_CODES`], with `event` for each control handed over
fn mixed_control_code_events<F: Fn(Control) -> Event>(event: F) -> [Event; 7] {
    let control = |tcc, op_type, clear, index| {
        let code = ControlCode::new(tcc, op_type, clear);
        event(Control::G12V1(Group12Var1::new(code, 1, 100, 200), index))
    };
    [
        Event::BeginControls,
        control(TripCloseCode::Nul, OpType::Nul, false, 0),
        control(TripCloseCode::Close, OpType::PulseOn, false, 2),
        control(TripCloseCode::Nul, OpType::PulseOff, false, 4),
        control(TripCloseCode::Nul, OpType::LatchOn, false, 5),
        control(TripCloseCode::Trip, OpType::LatchOff, true, 8),
        Event::EndControls,
    ]
}

// catches an undefined operation type passed to the handler, whatever the other bits of its control
// code, or the obsolete queue bit, a control code without either refused, the refusal missing from a
// function, and the controls after a refused one refused with it
#[test]
fn unsupported_control_codes_get_not_supported_and_the_others_are_executed() {
    let request = |seq: u8, function: FunctionCode| {
        let controls = MIXED_CONTROL_CODES.map(|(code, _)| (code, status::SUCCESS));
        with_objects([0xC0 | seq, function.as_u8()], &crobs(&controls))
    };
    let response = |seq| {
        with_objects(
            empty_response(seq, iin2::PARAMETER_ERROR),
            &crobs(&MIXED_CONTROL_CODES),
        )
    };
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    harness.test_request_response(&request(0, FunctionCode::Select), &response(0));
    harness.check_events(&mixed_control_code_events(Event::Select));

    harness.test_request_response(&request(1, FunctionCode::DirectOperate), &response(1));
    harness.check_events(&mixed_control_code_events(|c| {
        Event::Operate(c, OperateType::DirectOperate)
    }));

    harness.send_and_process(&request(2, FunctionCode::DirectOperateNoResponse));
    harness.check_events(&mixed_control_code_events(|c| {
        Event::Operate(c, OperateType::DirectOperateNoAck)
    }));
}

// catches a refusal after the handler was told that controls follow, one that depends on the other
// bits of the control code, and a control code checked before the status in the request or the limit
#[test]
fn a_request_of_unsupported_control_codes_is_answered_without_the_handler() {
    // an undefined operation type, the queue bit with every other field set, and both
    for code in [0x05, 0x71, 0x15] {
        named_case(format!("{code:#04X}"), || {
            let mut config = get_default_config();
            config.session.max_controls_per_request = Some(2);
            let mut outstation = TestOutstation::new(config);
            let mut harness = outstation.begin();

            harness.test_request_response(
                &with_objects(
                    [0xC0, FunctionCode::DirectOperate.as_u8()],
                    &crobs(&[(code, 0), (code, 1), (code, 0)]),
                ),
                &with_objects(
                    empty_response(0, iin2::PARAMETER_ERROR),
                    &crobs(&[
                        (code, status::NOT_SUPPORTED),
                        (code, status::FORMAT_ERROR),
                        (code, status::TOO_MANY_OPS),
                    ]),
                ),
            );
            harness.check_no_events();
        });
    }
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
        named_case(format!("{values:?}"), || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();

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
        });
    }
}

#[test]
fn select_answers_non_finite_analog_values_with_not_supported() {
    for values in NON_FINITE {
        named_case(format!("{values:?}"), || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();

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
        });
    }
}

#[test]
fn direct_operate_no_ack_does_not_pass_non_finite_analog_values_to_the_handler() {
    for values in NON_FINITE {
        named_case(format!("{values:?}"), || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();

            harness.send_and_process(&analog_control_request(
                0,
                FunctionCode::DirectOperateNoResponse,
                values,
            ));

            harness.check_events(&operated(OperateType::DirectOperateNoAck));
        });
    }
}

#[test]
fn direct_operate_passes_the_largest_finite_analog_values_to_the_handler() {
    let values = (f32::MAX, f64::MAX);
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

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

// catches an invalid request status checked before the control is counted, or after the analog value,
// and one that hides that the control is past the limit
#[test]
fn request_status_check_comes_after_the_control_limit_and_before_the_analog_value_check() {
    for values in NON_FINITE {
        named_case(format!("{values:?}"), || {
            let mut config = get_default_config();
            config.session.max_controls_per_request = Some(2);
            let mut outstation = TestOutstation::new(config);
            let mut harness = outstation.begin();
            let invalid = status::TIMEOUT;

            harness.test_request_response(
                &with_objects(
                    [0xC0, FunctionCode::DirectOperate.as_u8()],
                    &analog_controls(values, [status::SUCCESS, invalid, invalid]),
                ),
                &analog_control_response(
                    0,
                    0,
                    values,
                    [status::SUCCESS, status::FORMAT_ERROR, status::TOO_MANY_OPS],
                ),
            );
            harness.check_events(&operated(OperateType::DirectOperate));
        });
    }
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
                named_case(format!("limit {limit} {values:?} {function:?}"), || {
                    let mut config = get_default_config();
                    config.session.max_controls_per_request = Some(limit);
                    let mut outstation = TestOutstation::new(config);
                    let mut harness = outstation.begin();

                    harness.test_request_response(
                        &analog_control_request(0, function, values),
                        &analog_control_response(0, iin2, values, statuses),
                    );

                    let control = control_event(function, 7);
                    harness.check_events(&[Event::BeginControls, control, Event::EndControls]);
                });
            }
        }
    }
}
