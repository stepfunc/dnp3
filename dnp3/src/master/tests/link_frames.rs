// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Tasks over the real link and transport layers: what partial frames, API messages and link-layer
//! messages do to a task's response deadline and outcome

use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::app::{FunctionCode, Sequence};
use crate::link::error::{FrameError, LinkFault, ParseError};
use crate::link::LinkErrorMode;
use crate::master::error::TaskErrorKind;
use crate::master::tests::harness::link::{
    app_data, association_config, fragment, header_only, master_config, segment, LinkHarness,
    LINK_STATUS, OTHER, OUTSTATION, REQUEST_LINK_STATUS,
};
use crate::master::tests::harness::requests::{empty_response, unsol_null, unsol_with_data};
use crate::master::tests::harness::{barrier, AssocInfoEvent, ReadEvent, TestApp};
use crate::master::{AssociationHandle, Classes, ReadRequest, ReadType, TaskError, TaskType};
use crate::util::lifecycle::RunError;
use crate::util::test_support::watchdog;

const STEP: Duration = Duration::from_millis(250);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(1);

/// The kinds of task, which each compute their response deadline
#[derive(Copy, Clone, Debug)]
enum Kind {
    Read,
    NonRead,
    LinkStatus,
}

const KINDS: [Kind; 3] = [Kind::Read, Kind::NonRead, Kind::LinkStatus];

impl Kind {
    /// Start the task, which completes with the outcome and the time it completed
    fn spawn(
        self,
        association: AssociationHandle<TestApp>,
    ) -> JoinHandle<(Result<(), TaskError>, Instant)> {
        tokio::spawn(async move {
            let result = match self {
                Kind::Read => {
                    association
                        .read(ReadRequest::new().add_classes(Classes::class0()))
                        .await
                }
                Kind::NonRead => association.cold_restart().await.map(|_| ()),
                Kind::LinkStatus => association.check_link_status().await,
            };
            (result, Instant::now())
        })
    }

    /// The task type and function code the association is told about, if the task is reported
    fn reported(self) -> Option<(TaskType, FunctionCode)> {
        match self {
            Kind::Read => Some((TaskType::UserRead, FunctionCode::Read)),
            Kind::NonRead => Some((TaskType::Restart, FunctionCode::ColdRestart)),
            Kind::LinkStatus => None,
        }
    }

    /// What the association is told when the task starts
    fn start_events(self) -> Vec<AssocInfoEvent> {
        self.reported()
            .map(|(task_type, function)| {
                AssocInfoEvent::TaskStart(task_type, function, Sequence::new(0))
            })
            .into_iter()
            .collect()
    }

    /// What the association is told when the task ends with `result`
    fn end_events(self, result: Result<(), TaskError>) -> Vec<AssocInfoEvent> {
        self.reported()
            .map(|(task_type, function)| match result {
                Ok(()) => AssocInfoEvent::TaskSuccess(task_type, function, Sequence::new(0)),
                Err(err) => AssocInfoEvent::TaskFailure(task_type, err),
            })
            .into_iter()
            .collect()
    }

    /// The frame from the outstation that completes the task
    fn reply(self) -> Vec<u8> {
        match self {
            Kind::Read => fragment(OUTSTATION, &empty_response(Sequence::new(0))),
            Kind::NonRead => fragment(
                OUTSTATION,
                &[0xC0, 0x81, 0x00, 0x00, 52, 1, 0x07, 1, 0x02, 0x00],
            ),
            Kind::LinkStatus => header_only(OUTSTATION, LINK_STATUS),
        }
    }
}

/// Fragments that aren't valid responses: one too short for the IIN, and a solicited response with
/// the UNS bit
const MALFORMED: [&[u8]; 2] = [&[0xC0, 0x81, 0x00], &[0xD0, 0x81, 0x00, 0x00]];

/// Input that arrives while a task waits, without completing a fragment
#[derive(Copy, Clone, Debug)]
enum Trickle {
    /// first segments of a fragment, each one restarting the reassembly
    Segments,
    /// a link frame, one byte at a time
    LinkBytes,
}

/// Every step, the master processes an API message and receives part of a frame. Neither moves
/// the deadline, which is measured from the request.
async fn deadline_holds(kind: Kind, trickle: Trickle) {
    let mut harness = LinkHarness::new().await;
    let task = kind.spawn(harness.association.clone());
    harness.pop_write().await;
    let start = Instant::now();

    let frame = fragment(OUTSTATION, &empty_response(Sequence::new(0)));
    for step in 0..8u8 {
        match trickle {
            Trickle::Segments => {
                let data = empty_response(Sequence::new(0));
                harness
                    .read(&segment(OUTSTATION, true, false, step, &data))
                    .await
            }
            Trickle::LinkBytes => {
                let index = usize::from(step);
                harness.read(&frame[index..index + 1]).await
            }
        }
        barrier(&mut harness.master).await;
        tokio::time::advance(STEP).await;
    }

    let (result, completed) = task.await.unwrap();
    assert_eq!(
        result,
        Err(TaskErrorKind::ResponseTimeout.into()),
        "{kind:?} {trickle:?}"
    );
    let elapsed = completed.duration_since(start);
    assert!(
        elapsed >= RESPONSE_TIMEOUT && elapsed <= RESPONSE_TIMEOUT.saturating_add(STEP),
        "{kind:?} {trickle:?}: {elapsed:?}"
    );
    assert!(!harness.session.is_finished());
}

#[tokio::test(start_paused = true)]
async fn api_messages_and_partial_segments_do_not_extend_the_response_deadline() {
    watchdog(async {
        for kind in KINDS {
            deadline_holds(kind, Trickle::Segments).await;
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn api_messages_and_partial_link_frames_do_not_extend_the_response_deadline() {
    watchdog(async {
        for kind in KINDS {
            deadline_holds(kind, Trickle::LinkBytes).await;
        }
    })
    .await;
}

/// Start a link status request, returning the frame the master wrote
async fn start_link_status(
    harness: &mut LinkHarness,
) -> (Vec<u8>, JoinHandle<(Result<(), TaskError>, Instant)>) {
    let task = Kind::LinkStatus.spawn(harness.association.clone());
    let request = harness.pop_write().await;
    (request, task)
}

#[tokio::test(start_paused = true)]
async fn link_status_request_succeeds_on_a_link_status_response() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let (request, task) = start_link_status(&mut harness).await;
        // REQUEST_LINK_STATUS from the master to the outstation
        assert_eq!(request[3..8], [0xC9, 0x00, 0x04, 0x01, 0x00]);
        harness.read(&header_only(OUTSTATION, LINK_STATUS)).await;
        assert_eq!(task.await.unwrap().0, Ok(()));
    })
    .await;
}

/// A link frame that isn't the outstation's reply to a link status request
#[derive(Copy, Clone, Debug)]
enum WrongFrame {
    /// LINK_STATUS from another outstation
    OtherSource,
    /// REQUEST_LINK_STATUS from the outstation itself, which the link layer answers
    Request,
}

const WRONG_FRAMES: [WrongFrame; 2] = [WrongFrame::OtherSource, WrongFrame::Request];

impl WrongFrame {
    /// Deliver the frame to the master, checking any reply it writes
    async fn deliver(self, harness: &mut LinkHarness) {
        match self {
            WrongFrame::OtherSource => harness.read(&header_only(OTHER, LINK_STATUS)).await,
            WrongFrame::Request => {
                harness
                    .read(&header_only(OUTSTATION, REQUEST_LINK_STATUS))
                    .await;
                let reply = harness.pop_write().await;
                assert_eq!(reply[3..8], [0x8B, 0x00, 0x04, 0x01, 0x00]);
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn link_status_request_ignores_other_link_layer_messages_and_times_out() {
    watchdog(async {
        for frame in WRONG_FRAMES {
            let mut harness = LinkHarness::new().await;
            let (_, task) = start_link_status(&mut harness).await;
            frame.deliver(&mut harness).await;
            barrier(&mut harness.master).await;
            assert!(!task.is_finished(), "{frame:?}");
            assert_eq!(
                task.await.unwrap().0,
                Err(TaskErrorKind::ResponseTimeout.into()),
                "{frame:?}"
            );
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn link_status_request_succeeds_on_the_reply_after_other_link_layer_messages() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let (_, task) = start_link_status(&mut harness).await;
        for frame in WRONG_FRAMES {
            frame.deliver(&mut harness).await;
        }
        barrier(&mut harness.master).await;
        assert!(!task.is_finished());
        harness.read(&header_only(OUTSTATION, LINK_STATUS)).await;
        assert_eq!(task.await.unwrap().0, Ok(()));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn link_status_request_fails_on_a_fragment() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;

        // a solicited response
        let (_, task) = start_link_status(&mut harness).await;
        harness
            .read(&fragment(OUTSTATION, &empty_response(Sequence::new(0))))
            .await;
        assert_eq!(
            task.await.unwrap().0,
            Err(TaskErrorKind::UnexpectedResponseHeaders.into())
        );

        // a fragment too short to be a response
        let (_, task) = start_link_status(&mut harness).await;
        harness
            .read(&fragment(OUTSTATION, &[0xC0, 0x81, 0x00]))
            .await;
        assert_eq!(
            task.await.unwrap().0,
            Err(TaskErrorKind::UnexpectedResponseHeaders.into())
        );

        // a solicited response with the UNS bit
        let (_, task) = start_link_status(&mut harness).await;
        harness
            .read(&fragment(OUTSTATION, &[0xD0, 0x81, 0x00, 0x00]))
            .await;
        assert_eq!(
            task.await.unwrap().0,
            Err(TaskErrorKind::UnexpectedResponseHeaders.into())
        );

        // an unsolicited response, which is still processed and confirmed
        let (_, task) = start_link_status(&mut harness).await;
        harness
            .read(&fragment(OUTSTATION, &unsol_null(Sequence::new(3), false)))
            .await;
        let confirm = harness.pop_write().await;
        assert_eq!(app_data(&confirm), [0xD3, 0x00]);
        assert_eq!(
            task.await.unwrap().0,
            Err(TaskErrorKind::UnexpectedResponseHeaders.into())
        );
    })
    .await;
}

/// A malformed frame with `LinkErrorMode::Close` ends the session and fails the task with the
/// link-layer fault
#[tokio::test(start_paused = true)]
async fn a_task_fails_with_the_link_fault_that_ends_the_session() {
    watchdog(async {
        let mut harness =
            LinkHarness::create(master_config(), LinkErrorMode::Close, TestApp::new()).await;
        let task = Kind::Read.spawn(harness.association.clone());
        harness.pop_write().await;

        harness.io.read(&[0x05, 0x65]);
        let fault = LinkFault::from(ParseError::BadFrame(FrameError::UnexpectedStart2(0x65)));
        assert_eq!(
            task.await.unwrap().0,
            Err(TaskErrorKind::Link(fault).into())
        );
        assert_eq!(harness.session.await.unwrap().0, RunError::Link(fault));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn application_tasks_ignore_link_layer_messages() {
    watchdog(async {
        for kind in [Kind::Read, Kind::NonRead] {
            let mut harness = LinkHarness::new().await;
            let task = kind.spawn(harness.association.clone());
            harness.pop_write().await;

            harness.read(&header_only(OUTSTATION, LINK_STATUS)).await;
            harness
                .read(&header_only(OUTSTATION, REQUEST_LINK_STATUS))
                .await;
            // the link layer answers the request
            let reply = harness.pop_write().await;
            assert_eq!(reply[3..8], [0x8B, 0x00, 0x04, 0x01, 0x00], "{kind:?}");
            barrier(&mut harness.master).await;
            assert!(!task.is_finished(), "{kind:?}");

            harness.read(&kind.reply()).await;
            assert_eq!(task.await.unwrap().0, Ok(()), "{kind:?}");
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn tasks_ignore_malformed_fragments_from_other_outstations() {
    watchdog(async {
        for kind in KINDS {
            for malformed in MALFORMED {
                let (mut harness, mut info) = LinkHarness::reporting().await;
                let task = kind.spawn(harness.association.clone());
                harness.pop_write().await;
                barrier(&mut harness.master).await;
                assert_eq!(info.pop(), kind.start_events(), "{kind:?}");

                harness.read(&fragment(OTHER, malformed)).await;
                barrier(&mut harness.master).await;
                assert!(!task.is_finished(), "{kind:?} {malformed:?}");
                assert_eq!(harness.io.pop_event(), None, "{kind:?} {malformed:?}");
                assert_eq!(info.pop(), [], "{kind:?} {malformed:?}");

                harness.read(&kind.reply()).await;
                assert_eq!(task.await.unwrap().0, Ok(()), "{kind:?} {malformed:?}");
                barrier(&mut harness.master).await;
                assert_eq!(
                    info.pop(),
                    kind.end_events(Ok(())),
                    "{kind:?} {malformed:?}"
                );
            }
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn malformed_fragments_from_other_outstations_do_not_extend_the_response_deadline() {
    watchdog(async {
        for kind in KINDS {
            let (mut harness, mut info) = LinkHarness::reporting().await;
            let task = kind.spawn(harness.association.clone());
            harness.pop_write().await;
            let start = Instant::now();

            for malformed in MALFORMED {
                tokio::time::advance(STEP).await;
                harness.read(&fragment(OTHER, malformed)).await;
                barrier(&mut harness.master).await;
            }

            let (result, completed) = task.await.unwrap();
            assert_eq!(
                result,
                Err(TaskErrorKind::ResponseTimeout.into()),
                "{kind:?}"
            );
            assert_eq!(completed, start + RESPONSE_TIMEOUT, "{kind:?}");
            assert!(!harness.session.is_finished(), "{kind:?}");
            barrier(&mut harness.master).await;
            let mut events = kind.start_events();
            events.extend(kind.end_events(result));
            assert_eq!(info.pop(), events, "{kind:?}");
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn link_status_request_processes_responses_from_another_outstation_and_keeps_waiting() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let app = TestApp::new();
        let mut read_events = app.read_events();
        let mut info_events = app.assoc_events();
        harness
            .master
            .add_association(OTHER, association_config(), app)
            .await
            .unwrap();
        let (_, task) = start_link_status(&mut harness).await;

        // a solicited response, which is ignored
        harness
            .read(&fragment(OTHER, &empty_response(Sequence::new(0))))
            .await;
        // an unsolicited response, which is processed by the other association and confirmed to it
        harness
            .read(&fragment(
                OTHER,
                &unsol_with_data(Sequence::new(3), 7, false),
            ))
            .await;
        let confirm = harness.pop_write().await;
        // unconfirmed user data from the master to the other outstation
        assert_eq!(confirm[3..8], [0xC4, 0x00, 0x08, 0x01, 0x00]);
        assert_eq!(app_data(&confirm), [0xD3, 0x00]);
        barrier(&mut harness.master).await;
        assert_eq!(
            read_events.pop(),
            [
                ReadEvent::BeginFragment(ReadType::Unsolicited),
                ReadEvent::AnalogInput,
                ReadEvent::EndFragment(ReadType::Unsolicited),
            ]
        );
        assert_eq!(
            info_events.pop(),
            [AssocInfoEvent::Unsolicited(false, Sequence::new(3))]
        );
        assert!(!task.is_finished());
        assert_eq!(harness.io.pop_event(), None);

        harness.read(&Kind::LinkStatus.reply()).await;
        assert_eq!(task.await.unwrap().0, Ok(()));
    })
    .await;
}
