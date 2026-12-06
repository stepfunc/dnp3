// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! COLD_RESTART and WARM_RESTART: the time delay each returns, and the responses they reject

use core::time::Duration;

use crate::app::{ControlField, Iin, ObjectParseError, Sequence};
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorDetail;
use crate::master::session::core_harness::create_association;
use crate::master::tests::harness::link::{fragment, LinkHarness, OUTSTATION};
use crate::master::tests::harness::requests::response;
use crate::util::test_support::{named_case, watchdog};

#[derive(Copy, Clone, Debug)]
enum Restart {
    Cold,
    Warm,
}

impl Restart {
    fn function(self) -> u8 {
        match self {
            Restart::Cold => 0x0D,
            Restart::Warm => 0x0E,
        }
    }
}

/// A restart request, the objects of the response to it, and the result
struct Case {
    restart: Restart,
    objects: &'static [u8],
    expected: Result<Duration, TaskErrorDetail>,
}

const CASES: [Case; 16] = [
    // g52v1 with a count of one: 2 seconds
    Case {
        restart: Restart::Cold,
        objects: &[52, 1, 0x07, 1, 0x02, 0x00],
        expected: Ok(Duration::from_secs(2)),
    },
    // g52v2 with a count of one: 2 milliseconds
    Case {
        restart: Restart::Warm,
        objects: &[52, 2, 0x07, 1, 0x02, 0x00],
        expected: Ok(Duration::from_millis(2)),
    },
    // the unit is the variation's, whatever the restart: g52v2 for a cold restart, 2 milliseconds
    Case {
        restart: Restart::Cold,
        objects: &[52, 2, 0x07, 1, 0x02, 0x00],
        expected: Ok(Duration::from_millis(2)),
    },
    // and g52v1 for a warm restart, 2 seconds
    Case {
        restart: Restart::Warm,
        objects: &[52, 1, 0x07, 1, 0x02, 0x00],
        expected: Ok(Duration::from_secs(2)),
    },
    // g52v1 with a 2-byte count of one: 3 seconds
    Case {
        restart: Restart::Cold,
        objects: &[52, 1, 0x08, 1, 0, 0x03, 0x00],
        expected: Ok(Duration::from_secs(3)),
    },
    // g51v1 (CTO) instead of a time delay
    Case {
        restart: Restart::Cold,
        objects: &[51, 1, 0x07, 1, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        expected: Err(TaskErrorDetail::UnexpectedResponseHeaders),
    },
    // g1v2 with a 1-byte start/stop instead of a counted time delay
    Case {
        restart: Restart::Cold,
        objects: &[1, 2, 0x00, 0, 0, 0x01],
        expected: Err(TaskErrorDetail::UnexpectedResponseHeaders),
    },
    // g52v1 with a count of zero
    Case {
        restart: Restart::Cold,
        objects: &[52, 1, 0x07, 0],
        expected: Err(TaskErrorDetail::UnexpectedResponseHeaders),
    },
    // g52v1 with a count of two
    Case {
        restart: Restart::Cold,
        objects: &[52, 1, 0x07, 2, 0x02, 0x00, 0x03, 0x00],
        expected: Err(TaskErrorDetail::UnexpectedResponseHeaders),
    },
    // g52v2 with a count of zero
    Case {
        restart: Restart::Warm,
        objects: &[52, 2, 0x07, 0],
        expected: Err(TaskErrorDetail::UnexpectedResponseHeaders),
    },
    // g52v2 with a count of two
    Case {
        restart: Restart::Warm,
        objects: &[52, 2, 0x07, 2, 0x02, 0x00, 0x03, 0x00],
        expected: Err(TaskErrorDetail::UnexpectedResponseHeaders),
    },
    // two g52v2 headers, each with a count of one
    Case {
        restart: Restart::Warm,
        objects: &[52, 2, 0x07, 1, 0x02, 0x00, 52, 2, 0x07, 1, 0x03, 0x00],
        expected: Err(TaskErrorDetail::UnexpectedResponseHeaders),
    },
    // no object header
    Case {
        restart: Restart::Cold,
        objects: &[],
        expected: Err(TaskErrorDetail::UnexpectedResponseHeaders),
    },
    // two g52v1 time delays
    Case {
        restart: Restart::Cold,
        objects: &[52, 1, 0x07, 1, 0x02, 0x00, 52, 1, 0x07, 1, 0x03, 0x00],
        expected: Err(TaskErrorDetail::UnexpectedResponseHeaders),
    },
    // g52v1 cut short after its qualifier
    Case {
        restart: Restart::Cold,
        objects: &[52, 1, 0x07],
        expected: Err(TaskErrorDetail::MalformedResponse(
            ObjectParseError::InsufficientBytes,
        )),
    },
    // a variation of g52 that doesn't exist
    Case {
        restart: Restart::Warm,
        objects: &[52, 9, 0x07, 1, 0x02, 0x00],
        expected: Err(TaskErrorDetail::MalformedResponse(
            ObjectParseError::UnknownGroupVariation(52, 9),
        )),
    },
];

// catches a restart sent with the other function code, a time delay read with the wrong unit or
// count width, including a unit taken from the kind of restart instead of the variation, and a response with anything but exactly one g52v1 or g52v2 with a count of one
// that isn't rejected, or rejected with the wrong error
#[test]
fn restart_returns_the_time_delay_of_the_response() {
    for case in CASES {
        named_case(format!("{:?} {:?}", case.restart, case.objects), || {
            let mut harness = create_association(AssociationConfig::quiet());
            let restart = match case.restart {
                Restart::Cold => harness.cold_restart(),
                Restart::Warm => harness.warm_restart(),
            };

            let seq = Sequence::default();
            harness.expect_write_and_respond(
                &[0xC0, case.restart.function()],
                &response(
                    ControlField::response(seq, true, true, false),
                    Iin::default(),
                    case.objects,
                ),
            );

            assert_eq!(restart.take(), Some(case.expected.map_err(Into::into)));
            // nothing else is sent once the master has processed the response
            harness.expect_nothing_sent();
        });
    }
}

// catches a WARM_RESTART requested through the handle that is sent as a COLD_RESTART, or whose
// delay is read as seconds. On the Tokio driver, since the handle and the driver choose the
// request the core makes
#[tokio::test(start_paused = true)]
async fn warm_restart_through_the_handle_is_a_warm_restart() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let association = harness.association.clone();
        let restart = tokio::spawn(async move { association.warm_restart().await });

        harness.expect_request(0, &[0xC0, 0x0E]).await;
        let seq = Sequence::default();
        // g52v2 with a count of one: 2 milliseconds
        let delay = response(
            ControlField::response(seq, true, true, false),
            Iin::default(),
            &[52, 2, 0x07, 1, 0x02, 0x00],
        );
        harness.read(&fragment(OUTSTATION, &delay)).await;
        assert_eq!(restart.await.unwrap(), Ok(Duration::from_millis(2)));
    })
    .await;
}
