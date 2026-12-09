// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The master's next run after the connection drops or the channel is disabled starts the
//! association over: it redoes the startup sequence, ignores unsolicited data until the integrity
//! poll completes, and doesn't take the first unsolicited response for a repeat of the last one
//! before the run ended. A run that is dropped fails its requests as the master shutting down,
//! and leaves nothing for the next.

use crate::link::LinkErrorMode;
use std::io::ErrorKind;
use std::pin::pin;
use std::time::Duration;

use tokio::io::AsyncReadExt;

use crate::app::Shutdown;
use crate::master::messages::RequestMsg;
use crate::master::promise::Promise;
use crate::master::session::task::MasterTask;
use crate::master::tests::harness::link::{endpoint, fragment, LinkHarness, OUTSTATION};
use crate::master::tests::harness::requests::{
    class_0, disable_unsol_request, empty_response, enable_unsol_request, integrity_poll_request,
    unsol_confirm, unsol_with_data,
};
use crate::master::tests::harness::{barrier, startup_events, AssocInfoEvent, ReadEvent, TestApp};
use crate::master::{
    AssociationConfig, MasterChannel, MasterChannelConfig, MasterConfig, ReadType, TaskError,
};
use crate::phys::PhysLayer;
use crate::util::channel::DEFAULT_QUEUE_SIZE;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::test_support::{null, quiet, watchdog};

/// How the first session ends
#[derive(Copy, Clone, Debug)]
enum End {
    ConnectionDrop,
    Disable,
}

impl End {
    /// End the session, and start the next over a new connection, returning why the first ended
    async fn end(self, harness: &mut LinkHarness) -> RunError {
        match self {
            End::ConnectionDrop => {
                harness.io.read_error(ErrorKind::ConnectionReset);
                harness.respawn().await
            }
            End::Disable => {
                harness.master.disable().await.unwrap();
                let err = harness.respawn().await;
                harness.master.enable().await.unwrap();
                err
            }
        }
    }

    fn error(self) -> RunError {
        match self {
            End::ConnectionDrop => RunError::Io(ErrorKind::ConnectionReset.into()),
            End::Disable => RunError::Stop(StopReason::Disable),
        }
    }
}

fn unsolicited_analog() -> Vec<ReadEvent> {
    vec![
        ReadEvent::BeginFragment(ReadType::Unsolicited),
        ReadEvent::AnalogInput,
        ReadEvent::EndFragment(ReadType::Unsolicited),
    ]
}

/// Expect the master to send `request` in the frame with transport sequence `frame`, and answer it
/// with `response`
async fn exchange(harness: &mut LinkHarness, frame: u8, request: &[u8], response: &[u8]) {
    harness.expect_request(frame, request).await;
    harness.read(&fragment(OUTSTATION, response)).await;
}

/// Catches deleting any of the three resets in `Association::reset`: without
/// `auto_tasks.reset()` the second session sends no startup requests; without
/// `startup_integrity_done = false` it confirms and delivers the unsolicited data sent during the
/// integrity poll; without `last_unsol_frag = None` it takes the first unsolicited response for a
/// repeat and doesn't deliver it. Over the driver, which ends one session and begins the next
async fn next_session_starts_the_association_over(end: End) {
    let app = TestApp::new();
    let mut read_events = app.read_events();
    let mut assoc_events = app.assoc_events();
    let mut harness = LinkHarness::with_association(AssociationConfig::default(), app).await;
    exchange(
        &mut harness,
        0,
        &disable_unsol_request(0),
        &empty_response(0),
    )
    .await;
    exchange(
        &mut harness,
        1,
        &integrity_poll_request(1),
        &empty_response(1),
    )
    .await;
    exchange(
        &mut harness,
        2,
        &enable_unsol_request(2),
        &empty_response(2),
    )
    .await;
    read_events.pop();
    assoc_events.pop();

    let unsol_seq = 5;
    let last = unsol_with_data(unsol_seq, 42, false);
    harness.read(&fragment(OUTSTATION, &last)).await;
    harness.expect_request(3, &unsol_confirm(unsol_seq)).await;
    assert_eq!(read_events.pop(), unsolicited_analog());
    assert_eq!(
        assoc_events.pop(),
        [AssocInfoEvent::Unsolicited(false, unsol_seq)]
    );

    assert_eq!(end.end(&mut harness).await, end.error());

    // the startup sequence again, the request sequence numbers continuing from the first session
    // and the transport's starting over
    exchange(
        &mut harness,
        0,
        &disable_unsol_request(3),
        &empty_response(3),
    )
    .await;
    harness.expect_request(1, &integrity_poll_request(4)).await;
    // unsolicited data before the integrity poll completes is neither confirmed nor delivered: the
    // next write is the ENABLE_UNSOLICITED request
    harness
        .read(&fragment(OUTSTATION, &unsol_with_data(6, 43, false)))
        .await;
    harness
        .read(&fragment(OUTSTATION, &empty_response(4)))
        .await;
    exchange(
        &mut harness,
        2,
        &enable_unsol_request(5),
        &empty_response(5),
    )
    .await;

    assert_eq!(
        read_events.pop(),
        [
            ReadEvent::BeginFragment(ReadType::StartupIntegrity),
            ReadEvent::EndFragment(ReadType::StartupIntegrity),
        ]
    );
    assert_eq!(assoc_events.pop(), startup_events(3));

    // the same unsolicited response as the last one before the session ended isn't a repeat
    harness.read(&fragment(OUTSTATION, &last)).await;
    harness.expect_request(3, &unsol_confirm(unsol_seq)).await;
    assert_eq!(read_events.pop(), unsolicited_analog());
    assert_eq!(
        assoc_events.pop(),
        [AssocInfoEvent::Unsolicited(false, unsol_seq)]
    );
    assert_eq!(harness.io.pop_event(), None);
}

#[tokio::test]
async fn reconnect_starts_the_association_over() {
    watchdog(next_session_starts_the_association_over(
        End::ConnectionDrop,
    ))
    .await;
}

#[tokio::test]
async fn reenable_starts_the_association_over() {
    watchdog(next_session_starts_the_association_over(End::Disable)).await;
}

// catches a dropped run that leaves its task, or a queued request, in the master: the next
// connection would go on waiting for the response to the request written on this one, or send the
// queued one. And one that drops their promises rather than failing them with `Shutdown`, which a
// requester that tells the two apart would see as the master going away unreported
#[tokio::test(start_paused = true)]
async fn a_dropped_run_fails_its_requests_and_leaves_nothing_for_the_next_connection() {
    watchdog(async {
        let (mut master, rx) = MasterChannel::create(DEFAULT_QUEUE_SIZE);
        let mut task = MasterTask::new(
            Enabled::Yes,
            LinkErrorMode::Close,
            MasterChannelConfig::new(MasterConfig::new(endpoint(1))),
            rx,
        );
        let (stream, mut peer) = tokio::io::duplex(1024);
        let mut phys = PhysLayer::duplex(stream);
        // queued directly, so that the receiver tells a completed promise from a dropped one
        let (active, mut active_result) = Promise::one_shot();
        let (queued, mut queued_result) = Promise::one_shot();
        {
            let mut run = pin!(task.run(&mut phys, None));
            let association = tokio::select! {
                err = &mut run => panic!("the run ended: {err:?}"),
                res = master.add_association(endpoint(OUTSTATION), quiet(), null()) => res.unwrap(),
            };
            association
                .send_request(RequestMsg::Read(class_0(), active))
                .await
                .unwrap();
            let mut request = [0; 64];
            tokio::select! {
                err = &mut run => panic!("the run ended: {err:?}"),
                res = peer.read(&mut request) => assert_ne!(res.unwrap(), 0),
            }
            association
                .send_request(RequestMsg::Read(class_0(), queued))
                .await
                .unwrap();
            tokio::select! {
                err = &mut run => panic!("the run ended: {err:?}"),
                _ = barrier(&mut master) => {}
            }
        }
        assert_eq!(active_result.try_recv(), Ok(Err(shutdown())));
        assert_eq!(queued_result.try_recv(), Ok(Err(shutdown())));

        // the association has no startup tasks, so the next connection has nothing to send
        let (stream, mut peer) = tokio::io::duplex(1024);
        let mut phys = PhysLayer::duplex(stream);
        let mut byte = [0];
        tokio::select! {
            err = task.run(&mut phys, None) => panic!("the run ended: {err:?}"),
            res = tokio::time::timeout(Duration::from_secs(10), peer.read(&mut byte)) => {
                assert!(res.is_err(), "the master sent {res:?}");
            }
        }
    })
    .await;
}

/// The error the requests of a run that is dropped get
fn shutdown() -> TaskError {
    Shutdown::default().into()
}
