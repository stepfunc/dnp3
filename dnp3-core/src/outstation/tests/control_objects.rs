// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Every control object (g12v1, g41v1 to g41v4) with a 1-byte and a 2-byte count and prefix,
//! through every control function: the echo and the control callbacks, the handler's statuses and
//! the IIN2 they set, and the limit on the controls in one request

#![expect(
    clippy::arithmetic_side_effects,
    reason = "tests count the controls a limit admits"
)]

use crate::app::control::*;
use crate::app::{BufferSize, FunctionCode};
use crate::outstation::tests::harness::*;
use crate::outstation::traits::OperateType;
use crate::util::test_support::named_case;

use CommandStatus::{FormatError, HardwareError, NoSelect, NotSupported, Success, TooManyOps};

#[derive(Copy, Clone, Debug)]
enum Object {
    G12V1,
    G41V1,
    G41V2,
    G41V3,
    G41V4,
}

const OBJECTS: [Object; 5] = [
    Object::G12V1,
    Object::G41V1,
    Object::G41V2,
    Object::G41V3,
    Object::G41V4,
];

impl Object {
    fn group_var(self) -> [u8; 2] {
        match self {
            Object::G12V1 => [12, 1],
            Object::G41V1 => [41, 1],
            Object::G41V2 => [41, 2],
            Object::G41V3 => [41, 3],
            Object::G41V4 => [41, 4],
        }
    }

    /// the encoded object, without its trailing status byte
    fn value(self) -> &'static [u8] {
        match self {
            // CLOSE + PULSE_ON, count 1, on 100 ms, off 200 ms
            Object::G12V1 => &[0x41, 0x01, 100, 0, 0, 0, 200, 0, 0, 0],
            // -0x12345678, which uses all four bytes
            Object::G41V1 => &[0x88, 0xA9, 0xCB, 0xED],
            // 513
            Object::G41V2 => &[0x01, 0x02],
            // 2.5
            Object::G41V3 => &[0x00, 0x00, 0x20, 0x40],
            // 2.5
            Object::G41V4 => &[0, 0, 0, 0, 0, 0, 0x04, 0x40],
        }
    }

    /// the object as the control handler receives it
    fn control(self, index: u16) -> Control {
        match self {
            Object::G12V1 => Control::G12V1(
                Group12Var1 {
                    code: ControlCode::from_tcc_and_op_type(TripCloseCode::Close, OpType::PulseOn),
                    count: 1,
                    on_time: 100,
                    off_time: 200,
                    status: Success,
                },
                index,
            ),
            Object::G41V1 => Control::G41V1(Group41Var1::new(-0x1234_5678), index),
            Object::G41V2 => Control::G41V2(Group41Var2::new(513), index),
            Object::G41V3 => Control::G41V3(Group41Var3::new(2.5), index),
            Object::G41V4 => Control::G41V4(Group41Var4::new(2.5), index),
        }
    }
}

/// width of the count and index prefix
#[derive(Copy, Clone, Debug)]
enum Width {
    One,
    Two,
}

const WIDTHS: [Width; 2] = [Width::One, Width::Two];

impl Width {
    fn qualifier(self) -> u8 {
        match self {
            Width::One => 0x17,
            Width::Two => 0x28,
        }
    }

    fn write(self, value: u16, out: &mut Vec<u8>) {
        match self {
            Width::One => out.push(u8::try_from(value).unwrap()),
            Width::Two => out.extend_from_slice(&value.to_le_bytes()),
        }
    }

    /// two indices that fit the width, the two-byte ones using both bytes
    fn indices(self) -> [u16; 2] {
        match self {
            Width::One => [3, 4],
            Width::Two => [259, 513],
        }
    }
}

/// a header of one object type, and the index and status of each control in it
#[derive(Clone, Debug)]
struct Header {
    object: Object,
    width: Width,
    controls: Vec<(u16, CommandStatus)>,
}

impl Header {
    fn new(object: Object, width: Width, indices: &[u16]) -> Self {
        Self {
            object,
            width,
            controls: indices.iter().map(|&i| (i, Success)).collect(),
        }
    }

    /// two controls at `width.indices()`
    fn pair(object: Object, width: Width) -> Self {
        Self::new(object, width, &width.indices())
    }

    fn with_status<F: FnMut(u16) -> CommandStatus>(&self, mut status: F) -> Self {
        Self {
            controls: self.controls.iter().map(|&(i, _)| (i, status(i))).collect(),
            ..self.clone()
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.object.group_var());
        out.push(self.width.qualifier());
        self.width
            .write(u16::try_from(self.controls.len()).unwrap(), out);
        for &(index, status) in &self.controls {
            self.width.write(index, out);
            out.extend_from_slice(self.object.value());
            out.push(status.as_u8());
        }
    }
}

fn request(seq: u8, function: FunctionCode, headers: &[Header]) -> Vec<u8> {
    let mut out = vec![0xC0 | seq, function.as_u8()];
    for header in headers {
        header.write(&mut out);
    }
    out
}

/// response with the restart IIN, IIN2 `iin2` and `headers`
fn response(seq: u8, iin2: u8, headers: &[Header]) -> Vec<u8> {
    let mut out = empty_response(seq, iin2).to_vec();
    for header in headers {
        header.write(&mut out);
    }
    out
}

fn echo<F: FnMut(u16) -> CommandStatus>(headers: &[Header], mut status: F) -> Vec<Header> {
    headers.iter().map(|h| h.with_status(&mut status)).collect()
}

fn controls(headers: &[Header]) -> impl Iterator<Item = Control> + '_ {
    headers
        .iter()
        .flat_map(|h| h.controls.iter().map(|&(index, _)| h.object.control(index)))
}

fn select_events(headers: &[Header]) -> Vec<Event> {
    let mut events = vec![Event::BeginControls];
    events.extend(controls(headers).map(Event::Select));
    events.push(Event::EndControls);
    events
}

fn operate_events(headers: &[Header], op_type: OperateType) -> Vec<Event> {
    let mut events = vec![Event::BeginControls];
    events.extend(controls(headers).map(|c| Event::Operate(c, op_type)));
    events.push(Event::EndControls);
    events
}

/// SELECT then OPERATE, DIRECT_OPERATE and DIRECT_OPERATE_NO_ACK, each echoed and operated
fn run_every_function(headers: &[Header]) {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    let success = echo(headers, |_| Success);

    harness.test_request_response(
        &request(0, FunctionCode::Select, headers),
        &response(0, 0, &success),
    );
    harness.check_events(&select_events(headers));

    harness.test_request_response(
        &request(1, FunctionCode::Operate, headers),
        &response(1, 0, &success),
    );
    harness.check_events(&operate_events(headers, OperateType::SelectBeforeOperate));

    harness.test_request_response(
        &request(2, FunctionCode::DirectOperate, headers),
        &response(2, 0, &success),
    );
    harness.check_events(&operate_events(headers, OperateType::DirectOperate));

    harness.send_and_process(&request(3, FunctionCode::DirectOperateNoResponse, headers));
    harness.check_events(&operate_events(headers, OperateType::DirectOperateNoAck));
}

#[test]
fn each_control_object_at_each_width_is_echoed_and_operated_by_every_function() {
    for object in OBJECTS {
        for width in WIDTHS {
            named_case(format!("{object:?}, {width:?}"), || {
                run_every_function(&[Header::pair(object, width)]);
            });
        }
    }
}

fn every_object_at_both_widths() -> Vec<Header> {
    WIDTHS
        .into_iter()
        .flat_map(|width| OBJECTS.map(|object| Header::pair(object, width)))
        .collect()
}

#[test]
fn every_control_object_at_both_widths_in_one_request_is_echoed_and_operated_in_order() {
    run_every_function(&every_object_at_both_widths());
}

#[test]
fn operate_without_a_select_echoes_no_select_for_every_object_and_width() {
    let headers = every_object_at_both_widths();
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    harness.test_request_response(
        &request(0, FunctionCode::Operate, &headers),
        &response(0, 0, &echo(&headers, |_| NoSelect)),
    );
}

// catches a check that misses an object type or a function, compares only the low seven bits of the
// status, refuses the controls after the invalid one too or echoes the received status
#[test]
fn a_control_with_a_nonzero_request_status_gets_format_error_and_the_others_are_executed() {
    // the reserved bit alone, a status with a meaning only in responses, and the one that once
    // asked the outstation not to operate the control
    let invalid = [
        CommandStatus::Unknown(0x80),
        CommandStatus::Local,
        CommandStatus::NonParticipating,
    ];
    for object in OBJECTS {
        for width in WIDTHS {
            for status in invalid {
                named_case(format!("{object:?}, {width:?}, {status:?}"), || {
                    let [refused, valid] = width.indices();
                    let at_refused = |status| move |i| if i == refused { status } else { Success };
                    let headers = [Header::pair(object, width).with_status(at_refused(status))];
                    let echoed = echo(&headers, at_refused(FormatError));
                    let handled = [Header::new(object, width, &[valid])];
                    let mut outstation = TestOutstation::new(get_default_config());
                    let mut harness = outstation.begin();

                    harness.test_request_response(
                        &request(0, FunctionCode::DirectOperate, &headers),
                        &response(0, 0, &echoed),
                    );
                    harness.check_events(&operate_events(&handled, OperateType::DirectOperate));

                    harness.send_and_process(&request(
                        1,
                        FunctionCode::DirectOperateNoResponse,
                        &headers,
                    ));
                    harness
                        .check_events(&operate_events(&handled, OperateType::DirectOperateNoAck));

                    // the SELECT isn't recorded
                    harness.test_request_response(
                        &request(2, FunctionCode::Select, &headers),
                        &response(2, 0, &echoed),
                    );
                    harness.check_events(&select_events(&handled));
                    harness.test_request_response(
                        &request(3, FunctionCode::Operate, &headers),
                        &response(3, 0, &echo(&headers, |_| NoSelect)),
                    );
                    harness.check_no_events();
                });
            }
        }
    }
}

// catches a 2-byte count that wraps after 255 controls, and a control refused although it exactly
// fills the response
#[test]
fn an_echo_of_256_controls_with_2_byte_indices_fills_the_response_exactly() {
    let indices: Vec<u16> = (0..256).collect();
    let headers = [Header::new(Object::G41V2, Width::Two, &indices)];
    let expected = response(0, 0, &echo(&headers, |_| NoSelect));
    let mut config = get_default_config();
    config.session.solicited_buffer_size = BufferSize::saturating(expected.len());
    let mut outstation = TestOutstation::new(config);
    let mut harness = outstation.begin();

    // an OPERATE without a SELECT echoes every control with NO_SELECT, without the handler
    harness.test_request_response(&request(0, FunctionCode::Operate, &headers), &expected);
}

/// a one-byte g12v1 header at indices 3 and 4, then a two-byte g41v2 header at 259 and 513
fn two_headers() -> Vec<Header> {
    vec![
        Header::pair(Object::G12V1, Width::One),
        Header::pair(Object::G41V2, Width::Two),
    ]
}

/// the handler's status for some indices
type Statuses = &'static [(u16, CommandStatus)];

/// The handler's status for a SELECT or a DIRECT_OPERATE is echoed for each control, and
/// PARAMETER_ERROR is set only when the first control that fails is NOT_SUPPORTED. A SELECT with a
/// failed control isn't recorded, so the OPERATE after it gets NO_SELECT
#[test]
fn handler_statuses_are_echoed_and_not_supported_first_sets_parameter_error() {
    // (case, the handler's status for each index that doesn't succeed, IIN2)
    let cases: [(&str, Statuses, u8); 4] = [
        (
            "HARDWARE_ERROR and a status without a name, without PARAMETER_ERROR",
            &[(4, HardwareError), (513, CommandStatus::Unknown(200))],
            0,
        ),
        (
            "NOT_SUPPORTED, then HARDWARE_ERROR",
            &[(4, NotSupported), (259, HardwareError)],
            iin2::PARAMETER_ERROR,
        ),
        (
            "NOT_SUPPORTED for the last control",
            &[(513, NotSupported)],
            iin2::PARAMETER_ERROR,
        ),
        (
            "HARDWARE_ERROR, then NOT_SUPPORTED, without PARAMETER_ERROR",
            &[(4, HardwareError), (259, NotSupported)],
            0,
        ),
    ];
    let headers = two_headers();

    for (case, statuses, iin2) in cases {
        let status = |i| {
            statuses
                .iter()
                .find(|(x, _)| *x == i)
                .map_or(Success, |(_, s)| *s)
        };
        for function in [FunctionCode::DirectOperate, FunctionCode::Select] {
            named_case(format!("{case}, {function:?}"), || {
                let mut outstation = TestOutstation::new(get_default_config());
                let mut harness = outstation.begin();
                for &(index, status) in statuses {
                    harness.set_control_status(index, status);
                }

                harness.test_request_response(
                    &request(0, function, &headers),
                    &response(0, iin2, &echo(&headers, status)),
                );
                if function == FunctionCode::Select {
                    harness.check_events(&select_events(&headers));
                    harness.test_request_response(
                        &request(1, FunctionCode::Operate, &headers),
                        &response(1, 0, &echo(&headers, |_| NoSelect)),
                    );
                } else {
                    harness.check_events(&operate_events(&headers, OperateType::DirectOperate));
                }
            });
        }
    }
}

#[test]
fn handler_errors_during_operate_are_echoed() {
    let headers = two_headers();
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    harness.test_request_response(
        &request(0, FunctionCode::Select, &headers),
        &response(0, 0, &echo(&headers, |_| Success)),
    );
    harness.check_events(&select_events(&headers));

    harness.set_control_status(3, NotSupported);
    harness.set_control_status(259, CommandStatus::Unknown(0));
    harness.set_control_status(513, HardwareError);
    harness.test_request_response(
        &request(1, FunctionCode::Operate, &headers),
        &response(
            1,
            iin2::PARAMETER_ERROR,
            &echo(&headers, |i| match i {
                3 => NotSupported,
                259 => CommandStatus::Undefined,
                513 => HardwareError,
                _ => Success,
            }),
        ),
    );
    harness.check_events(&operate_events(&headers, OperateType::SelectBeforeOperate));
}

// catches a handler status that would be sent as another one, `Unknown(0)` sent as SUCCESS, echoed
// as it is: the SELECT would report success and select nothing. Also catches it read as the status
// its byte decodes to, which would select the controls, and the check made in one mode only
#[test]
fn a_handler_status_sent_as_another_one_is_echoed_as_undefined() {
    let headers = [Header::pair(Object::G12V1, Width::One)];
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.set_control_status(4, CommandStatus::Unknown(0));
    let undefined_at_4 = |i| {
        if i == 4 {
            CommandStatus::Undefined
        } else {
            Success
        }
    };

    harness.test_request_response(
        &request(0, FunctionCode::Select, &headers),
        &response(0, 0, &echo(&headers, undefined_at_4)),
    );
    harness.check_events(&select_events(&headers));

    harness.test_request_response(
        &request(1, FunctionCode::Operate, &headers),
        &response(1, 0, &echo(&headers, |_| NoSelect)),
    );
    harness.check_no_events();

    harness.test_request_response(
        &request(2, FunctionCode::DirectOperate, &headers),
        &response(2, 0, &echo(&headers, undefined_at_4)),
    );
    harness.check_events(&operate_events(&headers, OperateType::DirectOperate));
}

fn limited_outstation(max: u16) -> TestOutstation {
    let mut config = get_default_config();
    config.session.max_controls_per_request = Some(max);
    TestOutstation::new(config)
}

/// the first `admitted` controls of `headers`, in order
fn first(headers: &[Header], admitted: usize) -> Vec<Header> {
    let mut remaining = admitted;
    headers
        .iter()
        .map(|h| {
            let take = remaining.min(h.controls.len());
            remaining -= take;
            Header {
                controls: h.controls[..take].to_vec(),
                ..h.clone()
            }
        })
        .filter(|h| !h.controls.is_empty())
        .collect()
}

/// With a limit of `max` controls, every function hands the first `max` of the four controls in
/// `two_headers` to the handler, counting across headers, and echoes the rest with TOO_MANY_OPS. A
/// limit of zero starts no control callbacks at all, and a SELECT with a control past the limit
/// isn't recorded
#[test]
fn control_limit_admits_the_first_controls_and_echoes_the_rest_with_too_many_ops() {
    let cases = [
        ("4, the number of controls, admits them all", 4),
        ("3, which ends in the second header", 3),
        ("1", 1),
        ("0, which handles no controls", 0),
    ];

    for (case, max) in cases {
        named_case(case, || {
            let headers = two_headers();
            let admitted = usize::from(max).min(4);
            let echoed = {
                let mut seen = 0;
                echo(&headers, |_| {
                    seen += 1;
                    if seen <= admitted {
                        Success
                    } else {
                        TooManyOps
                    }
                })
            };
            let handled = first(&headers, admitted);
            let events = |events: Vec<Event>| if admitted == 0 { vec![] } else { events };
            let mut outstation = limited_outstation(max);
            let mut harness = outstation.begin();

            harness.test_request_response(
                &request(0, FunctionCode::DirectOperate, &headers),
                &response(0, 0, &echoed),
            );
            harness.check_events(&events(operate_events(
                &handled,
                OperateType::DirectOperate,
            )));
            harness.check_no_events();

            harness.send_and_process(&request(1, FunctionCode::DirectOperateNoResponse, &headers));
            harness.check_events(&events(operate_events(
                &handled,
                OperateType::DirectOperateNoAck,
            )));
            harness.check_no_events();

            harness.test_request_response(
                &request(2, FunctionCode::Select, &headers),
                &response(2, 0, &echoed),
            );
            harness.check_events(&events(select_events(&handled)));
            harness.check_no_events();

            if admitted == 4 {
                harness.test_request_response(
                    &request(3, FunctionCode::Operate, &headers),
                    &response(3, 0, &echoed),
                );
                harness.check_events(&operate_events(&headers, OperateType::SelectBeforeOperate));
            } else {
                harness.test_request_response(
                    &request(3, FunctionCode::Operate, &headers),
                    &response(3, 0, &echo(&headers, |_| NoSelect)),
                );
            }
        });
    }
}
