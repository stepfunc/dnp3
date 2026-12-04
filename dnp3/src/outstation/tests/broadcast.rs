// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What the functions an outstation accepts in a broadcast request do. A broadcast never gets a
//! response, but sets IIN1.0 in the next one. When IIN1.0 ends, broadcasts in the confirm waits and
//! broadcast ENABLE and DISABLE_UNSOLICITED are checked by the session property in
//! `session_model.rs`.

use crate::app::{FunctionCode, Timestamp};
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::tests::harness::core_harness::new_harness;
use crate::outstation::tests::harness::*;
use crate::outstation::traits::BroadcastAction;
use crate::outstation::{FreezeIndices, FreezeInterval, FreezeType};
use crate::util::test_support::named_case;

struct Case {
    name: &'static str,
    broadcast: bool,
    request: &'static [u8],
    /// the callbacks, ending with `broadcast_received`
    events: &'static [Event],
    /// IIN1 of the next response, besides IIN1.0
    iin1: u8,
}

const fn processed(function: FunctionCode) -> Event {
    Event::BroadcastReceived(function, BroadcastAction::Processed)
}

const CASES: &[Case] = &[
    Case {
        name: "WRITE of the absolute time",
        broadcast: true,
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
        broadcast: true,
        request: &[0xC0, 0x02, 80, 1, 0x00, 7, 7, 0x00],
        events: &[Event::ClearRestartIIN, processed(FunctionCode::Write)],
        iin1: 0,
    },
    Case {
        name: "IMMEDIATE_FREEZE_NR of all counters",
        broadcast: true,
        request: &[0xC0, 0x08, 20, 0, 0x06],
        events: &[
            Event::Freeze(FreezeIndices::All, FreezeType::ImmediateFreeze),
            processed(FunctionCode::ImmediateFreezeNoResponse),
        ],
        iin1: iin1::RESTART,
    },
    Case {
        name: "FREEZE_CLEAR_NR of counters 0 to 10",
        broadcast: true,
        request: &[0xC0, 0x0A, 20, 0, 0x00, 0, 10],
        events: &[
            Event::Freeze(FreezeIndices::Range(0, 10), FreezeType::FreezeAndClear),
            processed(FunctionCode::FreezeClearNoResponse),
        ],
        iin1: iin1::RESTART,
    },
    Case {
        name: "FREEZE_AT_TIME_NR of all counters",
        broadcast: true,
        request: &[
            0xC0, 0x0C, 50, 2, 0x07, 1, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0xAA, 0xBB, 0xCC, 0xDD,
            20, 0, 0x06,
        ],
        events: &[
            Event::Freeze(
                FreezeIndices::All,
                FreezeType::FreezeAtTime(FreezeInterval::PeriodicallyFreeze(
                    Timestamp::new(0xFF),
                    0xDDCC_BBAA,
                )),
            ),
            processed(FunctionCode::FreezeAtTimeNoResponse),
        ],
        iin1: iin1::RESTART,
    },
    Case {
        name: "IMMEDIATE_FREEZE_NR whose object header is cut short",
        broadcast: true,
        request: &[0xC0, 0x08, 20, 0],
        events: &[Event::BroadcastReceived(
            FunctionCode::ImmediateFreezeNoResponse,
            BroadcastAction::BadObjectHeaders,
        )],
        iin1: iin1::RESTART,
    },
    Case {
        name: "IMMEDIATE_FREEZE_NR of all counters, with broadcast support disabled",
        broadcast: false,
        request: &[0xC0, 0x08, 20, 0, 0x06],
        events: &[Event::BroadcastReceived(
            FunctionCode::ImmediateFreezeNoResponse,
            BroadcastAction::IgnoredByConfiguration,
        )],
        iin1: iin1::RESTART,
    },
];

#[test]
fn broadcast_requests_have_their_effect_without_a_response() {
    for case in CASES {
        named_case(case.name, || {
            let mut config = get_default_config();
            config.broadcast = case.broadcast;
            let mut harness = new_harness(config);

            harness.send_broadcast(BroadcastConfirmMode::NotRequired, case.request);
            harness.check_events(case.events);

            // the next thing the outstation sends is this response, with IIN1.0, so the broadcast
            // got no response
            harness.test_request_response(
                &record_current_time(1),
                &solicited(1, false, iin1::BROADCAST | case.iin1, 0),
            );
        });
    }
}
