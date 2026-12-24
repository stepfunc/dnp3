// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Which frames and fragments the outstation drops or answers, by their link source and
//! destination, fed as raw frames to its receive side: requests from another master or to
//! another address, broadcasts, fragments that aren't requests, in idle and in each confirm wait,
//! and the link activity that postpones the keep-alive

use core::time::Duration;

use crate::app::FunctionCode;
use crate::decode::{AppDecodeLevel, DecodeLevel, LinkDecodeLevel, TransportDecodeLevel};
use crate::link::header::{AnyAddress, BroadcastConfirmMode, ControlField, Header};
use crate::link::test_data;
use crate::link::EndpointAddress;
use crate::outstation::config::OutstationConfig;
use crate::outstation::session::core_harness::request_frames;
use crate::outstation::traits::{BroadcastAction, OperateType};
use crate::transport::sequence::Sequence;

use super::harness::*;

/// the addresses in `get_default_config`
const OUTSTATION: u16 = 10;
const MASTER: u16 = 1;
/// the other addresses the tests send from and to
const OTHER_MASTER: u16 = 2;
const OTHER_OUTSTATION: u16 = 11;
const SELF_ADDRESS: u16 = 0xFFFC;

/// g1v1 with binary input 0, which the confirm-wait tests add
const BINARY_0_CLASS_0_RESPONSE_SEQ_0: &[u8] = &[
    0xC0, 0x81, 0x80, 0x00, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01,
];
/// a READ whose object header is cut short
const MALFORMED_READ_SEQ_1: &[u8] = &[0xC1, 0x01, 60];
const UNKNOWN_FUNCTION_SEQ_1: &[u8] = &[0xC1, 0x70];
/// 0x83 (AUTHENTICATE_RESPONSE) isn't a function code the outstation knows
const UNKNOWN_FUNCTIONS_SEQ_1: &[&[u8]] = &[UNKNOWN_FUNCTION_SEQ_1, &[0xC1, 0x83, 0x80, 0x00]];
/// a fragment too short for a request header, which gets no response
const CONTROL_ONLY_SEQ_1: &[u8] = &[0xC1];
/// REQUEST_LINK_STATUS from the outstation to the master
const LINK_STATUS_REQUEST: &[u8] = &[0x05, 0x64, 0x05, 0x49, 0x01, 0x00, 0x0A, 0x00, 0xDB, 0x9B];
/// g41v2, index 7, value 513
const SELECT_SEQ_0: &[u8] = &[0xC0, 0x03, 41, 2, 0x17, 0x01, 0x07, 0x01, 0x02, 0x00];
const OPERATE_SEQ_1: &[u8] = &[0xC1, 0x04, 41, 2, 0x17, 0x01, 0x07, 0x01, 0x02, 0x00];
const UNKNOWN_FUNCTION_SEQ_0: &[u8] = &[0xC0, 0x70];
const SELECT_RESPONSE_SEQ_0: &[u8] = &[
    0xC0, 0x81, 0x80, 0x00, 41, 2, 0x17, 0x01, 0x07, 0x01, 0x02, 0x00,
];
const OPERATE_RESPONSE_SEQ_1: &[u8] = &[
    0xC1, 0x81, 0x80, 0x00, 41, 2, 0x17, 0x01, 0x07, 0x01, 0x02, 0x00,
];

/// fragments that aren't valid requests, each with sequence 1
const NOT_REQUESTS: &[&[u8]] = &[
    // empty fragment
    &[],
    // control field only
    &[0xC1],
    // response function codes
    &[0xC1, 0x81, 0x80, 0x00],
    &[0xF1, 0x82, 0x80, 0x00],
    // response function code without the IIN
    &[0xC1, 0x81, 0x80],
    // FIR without FIN, FIN without FIR, neither
    &[0x81, 0x01, 60, 1, 0x06],
    &[0x41, 0x01, 60, 1, 0x06],
    &[0x01, 0x01, 60, 1, 0x06],
    // UNS set on a READ
    &[0xD1, 0x01, 60, 1, 0x06],
    // a confirm with nothing to confirm
    &[0xC1, 0x00],
    &[0xD1, 0x00],
];

/// decoding off and fully on, which must not change what the outstation answers
fn decode_levels() -> [DecodeLevel; 2] {
    [
        DecodeLevel::default(),
        DecodeLevel {
            application: AppDecodeLevel::ObjectValues,
            transport: TransportDecodeLevel::Payload,
            link: LinkDecodeLevel::Payload,
        },
    ]
}

impl CoreHarness<'_> {
    /// The outstation sent nothing, wrote no link-layer reply and made no callback that the test
    /// hasn't looked at
    fn expect_nothing(&mut self) {
        self.expect_nothing_sent();
        self.expect_no_reply();
        self.check_no_events();
    }

    /// Feed `request` from `source` to `destination`, and expect nothing from the outstation
    fn send_dropped(&mut self, source: u16, destination: u16, request: &[u8]) {
        self.send_from(source, destination, request);
        self.expect_nothing();
    }

    /// Feed `request` from the master to the outstation
    fn send_from_master(&mut self, request: &[u8]) {
        self.send_from(MASTER, OUTSTATION, request);
    }

    /// a READ from the master is still answered normally, without anything left behind by the
    /// frames before it
    fn probe(&mut self) {
        self.send_from_master(&read_class_0(0));
        self.expect_response_to(MASTER, &empty_response(0, 0));
        self.expect_nothing();
    }
}

#[test]
fn request_to_another_outstation_is_dropped() {
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(get_default_config(), level);
        let mut harness = outstation.begin();
        harness.send_dropped(MASTER, OTHER_OUTSTATION, &read_class_0(1));
        harness.probe();
    }
}

#[test]
fn request_to_the_self_address_is_dropped_unless_enabled() {
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(get_default_config(), level);
        let mut harness = outstation.begin();
        harness.send_dropped(MASTER, SELF_ADDRESS, &read_class_0(1));
        harness.probe();

        let mut outstation =
            TestOutstation::logging(get_default_config().respond_to_self_address(true), level);
        let mut harness = outstation.begin();
        harness.send_from(MASTER, SELF_ADDRESS, &read_class_0(1));
        harness.expect_response_to(MASTER, &empty_response(1, 0));
        harness.probe();
    }
}

#[test]
fn valid_requests_from_another_master_are_dropped() {
    let requests: &[&[u8]] = &[
        &read_class_0(1),
        // malformed objects
        MALFORMED_READ_SEQ_1,
        // confirms
        &confirm(1),
        &unsolicited_confirm(1),
    ];
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(get_default_config(), level);
        let mut harness = outstation.begin();
        for app in requests {
            harness.send_dropped(OTHER_MASTER, OUTSTATION, app);
        }
        // a broadcast from another master doesn't set the broadcast IIN
        harness.send_dropped(
            OTHER_MASTER,
            BroadcastConfirmMode::NotRequired.address(),
            &read_class_0(1),
        );
        harness.probe();
    }
}

#[test]
fn requests_from_another_master_are_answered_when_any_master_is_allowed() {
    let config = get_default_config().respond_to_any_master(true);
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(config, level);
        let mut harness = outstation.begin();
        harness.send_from(OTHER_MASTER, OUTSTATION, &read_class_0(1));
        harness.expect_response_to(OTHER_MASTER, &empty_response(1, 0));
        harness.send_from(OTHER_MASTER, OUTSTATION, &[0xC2, 0x01, 60]);
        harness.expect_response_to(OTHER_MASTER, &[0xC2, 0x81, 0x80, 0x04]);
        harness.expect_nothing();
        harness.probe();
    }
}

/// The confirm that ends the wait comes from the configured master, so neither its source nor the
/// configured address is where the answer goes
#[test]
fn a_held_read_is_answered_to_the_master_that_sent_it() {
    let config = get_default_unsolicited_config().respond_to_any_master(true);
    let mut outstation = TestOutstation::new(config);
    let mut harness = outstation.begin();
    harness.expect_response_to(MASTER, &null_unsolicited(0));
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(0)]);

    harness.send_from(OTHER_MASTER, OUTSTATION, &read_class_0(1));
    harness.expect_nothing_sent();

    harness.send_from(MASTER, OUTSTATION, &unsolicited_confirm(0));
    harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
    harness.expect_response_to(OTHER_MASTER, &empty_response(1, 0));
    harness.expect_nothing_sent();
}

#[test]
fn unknown_function_is_answered_only_from_the_configured_master() {
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(get_default_config(), level);
        let mut harness = outstation.begin();
        for app in UNKNOWN_FUNCTIONS_SEQ_1 {
            harness.send_from_master(app);
            harness.expect_response_to(MASTER, &empty_response(1, iin2::NO_FUNC_CODE_SUPPORT));
            harness.expect_nothing();
            harness.send_dropped(OTHER_MASTER, OUTSTATION, app);
        }
        harness.probe();
    }
}

#[test]
fn unknown_function_from_another_master_is_answered_when_any_master_is_allowed() {
    let config = get_default_config().respond_to_any_master(true);
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(config, level);
        let mut harness = outstation.begin();
        for app in UNKNOWN_FUNCTIONS_SEQ_1 {
            harness.send_from(OTHER_MASTER, OUTSTATION, app);
            harness
                .expect_response_to(OTHER_MASTER, &empty_response(1, iin2::NO_FUNC_CODE_SUPPORT));
            harness.expect_nothing();
        }
        harness.probe();
    }
}

#[test]
fn malformed_request_from_the_master_is_answered() {
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(get_default_config(), level);
        let mut harness = outstation.begin();
        harness.send_from_master(MALFORMED_READ_SEQ_1);
        harness.expect_response_to(MASTER, &empty_response(1, iin2::PARAMETER_ERROR));
        harness.expect_nothing();
        harness.probe();
    }
}

#[test]
fn fragments_that_are_not_requests_are_dropped_from_any_master() {
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(get_default_config(), level);
        let mut harness = outstation.begin();
        for source in [MASTER, OTHER_MASTER] {
            for app in NOT_REQUESTS {
                harness.send_from(source, OUTSTATION, app);
                // the application hears only of its own master's confirms
                if let (MASTER, [control, 0x00]) = (source, app) {
                    let unsolicited = control & 0x10 != 0;
                    harness.check_events(&[Event::UnexpectedConfirm(unsolicited, 1)]);
                }
                harness.expect_nothing();
            }
        }
        harness.probe();
    }
}

#[test]
fn broadcast_gets_no_response_and_sets_the_broadcast_iin() {
    for level in decode_levels() {
        for mode in [
            BroadcastConfirmMode::NotRequired,
            BroadcastConfirmMode::Optional,
        ] {
            let mut outstation = TestOutstation::logging(get_default_config(), level);
            let mut harness = outstation.begin();
            harness.send_from(MASTER, mode.address(), &read_class_0(1));
            harness.check_events(&[Event::BroadcastReceived(
                FunctionCode::Read,
                BroadcastAction::UnsupportedFunction(FunctionCode::Read),
            )]);
            harness.expect_nothing();

            harness.send_from_master(&read_class_0(0));
            harness.expect_response_to(MASTER, &[0xC0, 0x81, 0x81, 0x00]);
            harness.expect_nothing();
            harness.probe();
        }

        // a mandatory broadcast asks for a confirm of the next response
        let mut outstation = TestOutstation::logging(get_default_config(), level);
        let mut harness = outstation.begin();
        harness.send_from(
            MASTER,
            BroadcastConfirmMode::Mandatory.address(),
            &read_class_0(1),
        );
        harness.check_events(&[Event::BroadcastReceived(
            FunctionCode::Read,
            BroadcastAction::UnsupportedFunction(FunctionCode::Read),
        )]);
        harness.expect_nothing();

        harness.send_from_master(&read_class_0(0));
        harness.expect_response_to(MASTER, &[0xE0, 0x81, 0x81, 0x00]);
        harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
        harness.send_from_master(&confirm(0));
        harness.check_events(&[
            Event::SolicitedConfirmReceived(0),
            Event::BeginConfirm,
            Event::EndConfirm(empty_buffer_state()),
        ]);
        harness.expect_nothing();
        harness.send_from_master(&read_class_0(1));
        harness.expect_response_to(MASTER, &empty_response(1, 0));
        harness.expect_nothing();
    }
}

/// READ class 1 with one binary event, which waits for a confirm with sequence 0
fn enter_sol_confirm_wait(harness: &mut CoreHarness) {
    harness.transaction(add_binary_event);
    harness.send_from_master(&read_class_1(0));
    harness.expect_response_to(MASTER, &g2v1_response(0, iin1::RESTART, 0, 0..1));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness.expect_nothing();
}

fn confirmed_events() -> [Event; 4] {
    [
        Event::SolicitedConfirmReceived(0),
        Event::BeginConfirm,
        Event::Cleared(0),
        Event::EndConfirm(empty_buffer_state()),
    ]
}

#[test]
fn solicited_confirm_wait_drops_requests_from_another_master() {
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(get_default_config(), level);
        let mut harness = outstation.begin();
        enter_sol_confirm_wait(&mut harness);

        harness.send_dropped(OTHER_MASTER, OUTSTATION, &confirm(0));
        harness.send_dropped(OTHER_MASTER, OUTSTATION, &read_class_0(1));
        harness.send_dropped(OTHER_MASTER, OUTSTATION, MALFORMED_READ_SEQ_1);
        for app in NOT_REQUESTS {
            harness.send_dropped(OTHER_MASTER, OUTSTATION, app);
        }

        harness.send_from_master(&confirm(0));
        harness.check_events(&confirmed_events());
        harness.expect_nothing();
        harness.send_from_master(&read_class_0(0));
        harness.expect_response_to(MASTER, BINARY_0_CLASS_0_RESPONSE_SEQ_0);
        harness.expect_nothing();
    }
}

#[test]
fn unknown_function_from_another_master_does_not_end_the_solicited_confirm_wait() {
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(get_default_config(), level);
        let mut harness = outstation.begin();
        enter_sol_confirm_wait(&mut harness);

        for app in UNKNOWN_FUNCTIONS_SEQ_1 {
            harness.send_dropped(OTHER_MASTER, OUTSTATION, app);
        }

        harness.send_from_master(&confirm(0));
        harness.check_events(&confirmed_events());
        harness.expect_nothing();
        harness.send_from_master(&read_class_0(0));
        harness.expect_response_to(MASTER, BINARY_0_CLASS_0_RESPONSE_SEQ_0);
        harness.expect_nothing();
    }
}

#[test]
fn unknown_function_from_the_master_ends_the_solicited_confirm_wait() {
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(get_default_config(), level);
        let mut harness = outstation.begin();
        enter_sol_confirm_wait(&mut harness);

        harness.send_from_master(UNKNOWN_FUNCTION_SEQ_1);
        harness.expect_response_to(MASTER, &[0xC1, 0x81, 0x82, 0x01]);
        harness.check_events(&[Event::SolicitedConfirmWaitNewRequest]);
        harness.expect_nothing();

        // the wait is over
        harness.send_from_master(&confirm(0));
        harness.check_events(&[Event::UnexpectedConfirm(false, 0)]);
        harness.expect_nothing();
    }
}

#[test]
fn request_from_the_master_ends_the_solicited_confirm_wait_and_is_answered() {
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(get_default_config(), level);
        let mut harness = outstation.begin();
        enter_sol_confirm_wait(&mut harness);

        harness.send_from_master(&read_class_0(1));
        harness.check_events(&[Event::SolicitedConfirmWaitNewRequest]);
        harness.expect_response_to(
            MASTER,
            &[
                0xC1, 0x81, 0x82, 0x00, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01,
            ],
        );
        harness.expect_nothing();
    }
}

#[test]
fn unsolicited_confirm_wait_drops_requests_from_another_master() {
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(get_default_unsolicited_config(), level);
        let mut harness = outstation.begin();
        harness.expect_response_to(MASTER, &null_unsolicited(0));
        harness.check_events(&[Event::EnterUnsolicitedConfirmWait(0)]);

        harness.send_dropped(OTHER_MASTER, OUTSTATION, &unsolicited_confirm(0));
        harness.send_dropped(OTHER_MASTER, OUTSTATION, &read_class_0(1));
        harness.send_dropped(OTHER_MASTER, OUTSTATION, MALFORMED_READ_SEQ_1);
        for app in NOT_REQUESTS {
            harness.send_dropped(OTHER_MASTER, OUTSTATION, app);
        }

        for app in UNKNOWN_FUNCTIONS_SEQ_1 {
            harness.send_dropped(OTHER_MASTER, OUTSTATION, app);
        }

        harness.send_from_master(&unsolicited_confirm(0));
        harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
        harness.expect_nothing();
        harness.probe();
    }
}

const KEEP_ALIVE_PERIOD: Duration = Duration::from_secs(10);
const ACTIVITY_AT: Duration = Duration::from_secs(4);

impl CoreHarness<'_> {
    /// Run the core deadline by deadline until it sends something, and return when that was,
    /// since the outstation was built
    fn until_sent(&mut self) -> Duration {
        while !self.has_sent() {
            self.advance_to_next_deadline();
        }
        self.elapsed()
    }
}

/// send `request` from `source` at 4 seconds, expecting `response`, and return when the link
/// status request goes out
fn link_status_request_after(
    config: OutstationConfig,
    level: DecodeLevel,
    source: u16,
    request: &[u8],
    response: Option<(u16, &[u8])>,
) -> Duration {
    let mut outstation = TestOutstation::logging(with_keep_alive(config, KEEP_ALIVE_PERIOD), level);
    let mut harness = outstation.begin();
    harness.advance(ACTIVITY_AT);
    harness.send_from(source, OUTSTATION, request);
    if let Some((destination, app)) = response {
        harness.expect_response_to(destination, app);
    }
    harness.expect_nothing();
    let at = harness.until_sent();
    harness.expect_link_status_request_frame(LINK_STATUS_REQUEST);
    at
}

#[test]
fn header_error_from_another_master_does_not_postpone_the_link_status_request() {
    for level in decode_levels() {
        for app in [UNKNOWN_FUNCTION_SEQ_1, CONTROL_ONLY_SEQ_1] {
            assert_eq!(
                link_status_request_after(get_default_config(), level, OTHER_MASTER, app, None),
                KEEP_ALIVE_PERIOD
            );
        }
    }
}

#[test]
fn header_error_from_the_master_postpones_the_link_status_request() {
    for level in decode_levels() {
        for (app, response) in [
            (
                UNKNOWN_FUNCTION_SEQ_1,
                Some((MASTER, &empty_response(1, iin2::NO_FUNC_CODE_SUPPORT)[..])),
            ),
            (CONTROL_ONLY_SEQ_1, None),
        ] {
            assert_eq!(
                link_status_request_after(get_default_config(), level, MASTER, app, response),
                ACTIVITY_AT + KEEP_ALIVE_PERIOD
            );
        }
    }
}

#[test]
fn header_error_from_another_master_postpones_the_link_status_request_when_any_master_is_allowed() {
    let config = get_default_config().respond_to_any_master(true);
    for level in decode_levels() {
        for (app, response) in [
            (
                UNKNOWN_FUNCTION_SEQ_1,
                Some((
                    OTHER_MASTER,
                    &empty_response(1, iin2::NO_FUNC_CODE_SUPPORT)[..],
                )),
            ),
            (CONTROL_ONLY_SEQ_1, None),
        ] {
            assert_eq!(
                link_status_request_after(config, level, OTHER_MASTER, app, response),
                ACTIVITY_AT + KEEP_ALIVE_PERIOD
            );
        }
    }
}

/// SELECT from the master, then an unknown function from another master, then the OPERATE
fn unknown_function_from_another_master_keeps_the_selection(harness: &mut CoreHarness) {
    harness.send_from_master(SELECT_SEQ_0);
    harness.expect_response_to(MASTER, SELECT_RESPONSE_SEQ_0);
    harness.check_events(&selected());
    harness.expect_nothing();

    for app in [UNKNOWN_FUNCTION_SEQ_0, UNKNOWN_FUNCTION_SEQ_1] {
        harness.send_dropped(OTHER_MASTER, OUTSTATION, app);
    }

    harness.send_from_master(OPERATE_SEQ_1);
    harness.expect_response_to(MASTER, OPERATE_RESPONSE_SEQ_1);
    harness.check_events(&operated(OperateType::SelectBeforeOperate));
    harness.expect_nothing();
}

#[test]
fn unknown_function_from_another_master_between_select_and_operate_keeps_the_selection() {
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(get_default_config(), level);
        let mut harness = outstation.begin();
        unknown_function_from_another_master_keeps_the_selection(&mut harness);
    }
}

#[test]
fn unknown_function_from_another_master_keeps_the_selection_in_the_unsolicited_confirm_wait() {
    for level in decode_levels() {
        let mut outstation = TestOutstation::logging(get_default_unsolicited_config(), level);
        let mut harness = outstation.begin();
        harness.expect_response_to(MASTER, &null_unsolicited(0));
        harness.check_events(&[Event::EnterUnsolicitedConfirmWait(0)]);
        harness.expect_nothing();

        unknown_function_from_another_master_keeps_the_selection(&mut harness);

        harness.send_from_master(&unsolicited_confirm(0));
        harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
        harness.expect_nothing();
    }
}

/// a header-only frame with the link control octet `control`
fn header_only(control: u8, destination: u16, source: u16) -> Vec<u8> {
    test_data::header_only(Header::new(
        ControlField::from(control),
        AnyAddress::from(destination),
        AnyAddress::from(source),
    ))
}

impl CoreHarness<'_> {
    /// send the master's REQUEST_LINK_STATUS and expect the outstation's LINK_STATUS reply
    fn exchange_link_status(&mut self) {
        self.send_raw(&header_only(0xC9, OUTSTATION, MASTER));
        self.expect_reply(&header_only(0x0B, MASTER, OUTSTATION));
    }
}

// catches a raw feed that stops at the first frame that completes input or a reply, leaving the
// frames read with it unprocessed until the next feed
#[test]
fn every_frame_of_one_raw_feed_is_processed() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    let link_status_request = header_only(0xC9, OUTSTATION, MASTER);
    let link_status = header_only(0x0B, MASTER, OUTSTATION);
    harness.send_raw(&[link_status_request.as_slice(), &link_status_request].concat());
    harness.expect_reply(&link_status);
    harness.expect_reply(&link_status);

    let read = request_frames(
        EndpointAddress::raw(MASTER),
        EndpointAddress::raw(OUTSTATION),
        &mut Sequence::default(),
        &read_class_0(1),
    );
    harness.send_raw(&[read.as_slice(), &link_status_request].concat());
    harness.expect_response_to(MASTER, &empty_response(1, 0));
    harness.expect_reply(&link_status);
    harness.expect_nothing();
}

#[test]
fn link_status_request_from_the_master_postpones_the_link_status_request() {
    let mut outstation = TestOutstation::logging(
        with_keep_alive(get_default_config(), KEEP_ALIVE_PERIOD),
        DecodeLevel::default(),
    );
    let mut harness = outstation.begin();
    harness.advance(ACTIVITY_AT);
    harness.exchange_link_status();
    harness.expect_nothing();
    assert_eq!(harness.until_sent(), ACTIVITY_AT + KEEP_ALIVE_PERIOD);
    harness.expect_link_status_request_frame(LINK_STATUS_REQUEST);
}

#[test]
fn link_status_request_from_the_master_in_the_solicited_confirm_wait_postpones_the_link_status_request(
) {
    let mut outstation = TestOutstation::logging(
        with_keep_alive(get_default_config(), KEEP_ALIVE_PERIOD),
        DecodeLevel::default(),
    );
    let mut harness = outstation.begin();
    enter_sol_confirm_wait(&mut harness);
    harness.advance(ACTIVITY_AT);
    harness.exchange_link_status();
    harness.expect_nothing();

    // the confirm wait times out at 5 seconds, before the link status request is due
    assert_eq!(harness.until_sent(), ACTIVITY_AT + KEEP_ALIVE_PERIOD);
    harness.expect_link_status_request_frame(LINK_STATUS_REQUEST);
    harness.check_events(&[Event::SolicitedConfirmTimeout(0)]);
}

/// the null unsolicited response is sent again every 5 seconds, and the link status request is
/// only checked between the waits
#[test]
fn link_status_request_from_the_master_in_the_unsolicited_confirm_wait_postpones_the_link_status_request(
) {
    let mut outstation = TestOutstation::logging(
        with_keep_alive(get_default_unsolicited_config(), KEEP_ALIVE_PERIOD),
        DecodeLevel::default(),
    );
    let mut harness = outstation.begin();
    harness.expect_response_to(MASTER, &null_unsolicited(0));
    harness.advance(ACTIVITY_AT);
    harness.exchange_link_status();

    // due at 14 seconds, so after the wait that ends at 15, not the one that ends at 10
    assert_eq!(harness.until_sent(), Duration::from_secs(5));
    harness.expect_response_to(MASTER, &null_unsolicited(1));
    assert_eq!(harness.until_sent(), Duration::from_secs(10));
    harness.expect_response_to(MASTER, &null_unsolicited(2));
    assert_eq!(harness.until_sent(), Duration::from_secs(15));
    harness.expect_link_status_request_frame(LINK_STATUS_REQUEST);
    // then the retry that wait was for
    harness.expect_response_to(MASTER, &null_unsolicited(3));
    harness.check_events(&[
        Event::EnterUnsolicitedConfirmWait(0),
        Event::UnsolicitedConfirmTimeout(0, false),
        Event::EnterUnsolicitedConfirmWait(1),
        Event::UnsolicitedConfirmTimeout(1, false),
        Event::EnterUnsolicitedConfirmWait(2),
        Event::UnsolicitedConfirmTimeout(2, false),
        Event::EnterUnsolicitedConfirmWait(3),
    ]);
}
