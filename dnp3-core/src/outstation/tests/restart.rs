// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! COLD_RESTART and WARM_RESTART, answered with the delay the application returns, and the WRITE
//! of the restart IIN, which may only clear it

use crate::outstation::tests::harness::*;
use crate::outstation::traits::RestartDelay;
use crate::util::test_support::named_case;

/// WRITE of g80v1 index 7 (IIN1.7) with `value`
const fn write_restart_iin(seq: u8, value: u8) -> [u8; 8] {
    [0xC0 | seq, 0x02, 80, 1, 0x00, 7, 7, value]
}

const COLD_RESTART: &[u8] = &[0xC0, 13];
const WARM_RESTART: &[u8] = &[0xC0, 14];

/// g52v1 (coarse, seconds) with a count of 1 and the delay 0xCAFE
const DELAY_COARSE: &[u8] = &[0x34, 0x01, 0x07, 0x01, 0xFE, 0xCA];

/// the response to the WRITE already has IIN1.7 clear
#[test]
fn write_of_the_restart_iin_to_zero_clears_it() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.test_request_response(&write_restart_iin(0, 0), &solicited(0, false, 0, 0));
    harness.check_events(&[Event::ClearRestartIIN]);
}

/// catches the two restarts swapped, a delay sent in the other variation or byte order, and a
/// restart the application doesn't support answered without IIN2.0
#[test]
fn restarts_are_answered_with_the_delay_the_application_returns() {
    type Restart = fn(Option<RestartDelay>) -> Event;
    // (restart, request, its callback)
    let restarts: [(&str, &[u8], Restart); 2] = [
        ("cold", COLD_RESTART, Event::ColdRestart),
        ("warm", WARM_RESTART, Event::WarmRestart),
    ];
    // (the application's delay, the response's objects and IIN2)
    let delays: [(Option<RestartDelay>, &[u8], u8); 3] = [
        (None, &[], iin2::NO_FUNC_CODE_SUPPORT),
        (Some(RestartDelay::Milliseconds(0xCAFE)), &g52v2(0xCAFE), 0),
        (Some(RestartDelay::Seconds(0xCAFE)), DELAY_COARSE, 0),
    ];

    for (restart, request, callback) in restarts {
        for (delay, objects, iin2) in delays {
            named_case(format!("{restart} restart, delay {delay:?}"), || {
                let mut outstation = TestOutstation::new(get_default_config());
                let mut harness = outstation.begin();
                harness.application_data.lock().unwrap().restart_delay = delay;
                harness.test_request_response(
                    request,
                    &with_objects(empty_response(0, iin2), objects),
                );
                harness.check_events(&[callback(delay)]);
            });
        }
    }
}

/// Any variation of an output command group (g41v0) is known only to ASSIGN_CLASS, so a
/// COLD_RESTART naming it fails to parse and never restarts. Catches the variation recognized for
/// every function, which lets the restart run
#[test]
fn a_cold_restart_naming_output_commands_is_rejected_whole() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.application_data.lock().unwrap().restart_delay =
        Some(RestartDelay::Milliseconds(0xCAFE));
    harness.test_request_response(
        &[0xC0, 13, 41, 0, 0x06],
        &empty_response(0, iin2::OBJECT_UNKNOWN),
    );
    harness.check_no_events();
}

#[test]
fn write_of_the_restart_iin_to_one_sets_parameter_error_and_keeps_it_set() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    harness.test_request_response(
        &write_restart_iin(0, 1),
        &empty_response(0, iin2::PARAMETER_ERROR),
    );
    // IIN1.7 is still set in the next response
    harness.test_request_response(&read_class_0(1), &empty_response(1, 0));
}

/// Only the restart IIN can be written: another index of a g80v1 header sets PARAMETER_ERROR
/// whether it's set or clear, and the restart IIN in the same header is still cleared. Catches a
/// write of another index accepted without the error for either value, and a header that stops
/// before index 7
#[test]
fn write_of_iin_indices_other_than_restart_sets_parameter_error() {
    // indices 6 and 7 with a 1-byte start and stop, 7 clear
    let cases = [("index 6 set", 0x01), ("index 6 clear", 0x00)];

    for (case, bits) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();

            harness.test_request_response(
                &[0xC0, 0x02, 80, 1, 0x00, 6, 7, bits],
                &solicited(0, false, 0, iin2::PARAMETER_ERROR),
            );
            harness.check_events(&[Event::ClearRestartIIN]);
        });
    }
}
