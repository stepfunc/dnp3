// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Associations that share a link: a response from one outstation counts as activity on its own
//! association, whichever association's task is waiting

use crate::master::tests::harness::OTHER;
use core::time::Duration;

use crate::app::{Period, Sequence};
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorDetail;
use crate::master::session::core_harness::{create_association, Transmission};
use crate::master::tests::harness::requests::{class_0, class_0_request, empty_response};
use crate::master::tests::harness::TestApp;
use crate::master::TaskError;
use crate::util::test_support::{named_case, Sent};

const COLD_RESTART: u8 = 0x0D;

/// The kinds of task, which each read and filter fragments
#[derive(Copy, Clone, Debug)]
enum Kind {
    NonRead,
    Read,
    LinkStatus,
}

// catches a response from an outstation that refreshes its keep-alive only while its own
// association's task waits, or only for some kinds of task. Its keep-alive is due at 10 s unless
// the response at 9 s refreshes it, so a link status request would go out as soon as the other
// association's task times out at 14 s, ahead of the read made then
#[test]
fn response_from_another_outstation_during_any_task_refreshes_its_own_keep_alive() {
    for kind in [Kind::NonRead, Kind::Read, Kind::LinkStatus] {
        named_case(format!("{kind:?}"), || {
            // the harness outstation, which sends every response, has a 10 second keep-alive
            let config = AssociationConfig {
                keep_alive: Some(Period::saturating(Duration::from_secs(10))),
                ..AssociationConfig::quiet()
            };
            let mut master = create_association(config);
            let mut harness = master.begin();
            // a second outstation on the same link, which waits 5 s for a response
            harness
                .add_association(OTHER, AssociationConfig::quiet(), TestApp::new())
                .unwrap();

            harness.advance(Duration::from_secs(9));

            // while a request to the second outstation is outstanding, the harness outstation
            // sends a response
            let other = harness.association(OTHER);
            let task: Box<dyn Fn() -> Option<Result<(), TaskError>>> = match kind {
                Kind::NonRead => {
                    let restart = other.cold_restart();
                    Box::new(move || restart.take().map(|result| result.map(|_| ())))
                }
                Kind::Read => {
                    let read = other.read(class_0());
                    Box::new(move || read.take())
                }
                Kind::LinkStatus => {
                    let check = other.check_link_status();
                    Box::new(move || check.take())
                }
            };
            match kind {
                Kind::NonRead => harness.expect_write_to(OTHER, &[0xC0, COLD_RESTART]),
                Kind::Read => harness.expect_write_to(OTHER, &class_0_request(Sequence::new(0))),
                Kind::LinkStatus => assert_eq!(
                    harness.next_transmission(),
                    Some(Transmission {
                        to: OTHER,
                        at: Duration::from_secs(9),
                        sent: Sent::LinkStatusRequest,
                    })
                ),
            }
            harness.process_response(&empty_response(Sequence::new(0)));

            // the task ignores the response, which isn't from its outstation, and times out at
            // 14 s, not before
            harness.advance(Duration::from_millis(4_999));
            assert_eq!(task(), None);
            harness.advance(Duration::from_millis(1));
            assert_eq!(task(), Some(Err(TaskErrorDetail::ResponseTimeout.into())));

            let read = harness.read(class_0());
            harness.expect_write(&class_0_request(Sequence::new(0)));
            harness.process_response(&empty_response(Sequence::new(0)));
            assert_eq!(read.take(), Some(Ok(())));
        });
    }
}
