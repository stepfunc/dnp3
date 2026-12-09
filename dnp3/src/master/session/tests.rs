// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The master's Tokio driver at the byte level: that a link-layer reply whose write stalls is
//! written whole however long that takes, unless a shutdown ends it, that a ready handle queue
//! doesn't hold up the master, and that a run of commands without acknowledgement doesn't hold up
//! a handle message

use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dnp3_core::driver::{LinkIdentity, PhysAddr};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::task::JoinHandle;

use super::task::MasterTask;
use crate::app::ResponseHeader;
use crate::decode::DecodeLevel;
use crate::link::LinkErrorMode;
use crate::master::messages::{MasterMsg, Message};
use crate::master::promise::Promise;
use crate::master::tests::harness::link::{endpoint, request_segment, MASTER, OUTSTATION};
use crate::master::tests::harness::requests::{
    class_0, class_0_request, crob, disable_unsol_request,
};
use crate::master::{
    AssociationConfig, MasterApplication, MasterChannel, MasterChannelConfig, MasterConfig,
    NoReader, ReadHandler, ReadType, TaskError,
};
use crate::phys::PhysLayer;
use crate::util::channel::{request_queue, RequestSender};
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::test_support::{
    link_frame, null, poll_once, quiet, segment_frame, transport_header, watchdog, NullHandler,
    MASTER_REPLY, MASTER_REQUEST, OUTSTATION_REQUEST,
};

// catches a driver that cancels a stalled link-layer reply for a handle message and writes it
// again from its start when the request the message queues goes out, so the peer would get the
// reply's first bytes twice. And one that writes anything after the request, such as the
// request again
#[tokio::test(start_paused = true)]
async fn a_request_queued_while_a_reply_stalls_follows_the_whole_reply() {
    watchdog(async {
        let (channel, mut task) = master();
        // the stream holds 4 bytes, so the reply stops part way while the peer doesn't read
        let (mut io, mut peer) = connection(4);
        let peer_side = async {
            let association = channel
                .add_association(endpoint(OUTSTATION), quiet(), null())
                .await
                .unwrap();
            peer.write_all(&OUTSTATION_REQUEST).await.unwrap();
            // the master reads the link status request and writes what fits of its reply
            tokio::time::sleep(Duration::from_millis(1)).await;
            let mut check = pin!(association.check_link_status());
            assert!(poll_once(check.as_mut()).is_pending());
            let mut received = [0; 20];
            peer.read_exact(&mut received).await.unwrap();
            // the master keeps running, waiting for the response, and writes nothing more
            let mut byte = [0];
            let more = tokio::time::timeout(Duration::from_millis(100), peer.read(&mut byte)).await;
            assert!(more.is_err(), "unexpected {more:?}");
            received
        };
        let received = run_beside(&mut task, &mut io, None, peer_side).await;
        assert_eq!(received[..], [MASTER_REPLY, MASTER_REQUEST].concat());
    })
    .await;
}

// catches a driver that cuts a stalled reply short, for a handle message or when the response
// timeout passes, which the stall outlasts: going on with the connection would leave the peer
// with part of the reply, or with its first bytes twice once it's written again, and ending it
// would fail the READ. And one that loses the response the reply's frame carried, which was read
// in time
#[tokio::test(start_paused = true)]
async fn a_stalled_ack_outlasts_a_handle_message_and_its_response_completes_the_read() {
    watchdog(async {
        let (channel, mut peer, read, driver) = stalled_ack_to_a_response().await;
        let other = channel.clone();
        let level = tokio::spawn(async move { other.get_decode_level().await });
        // the READ's response would have timed out 5 s after it went out
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert!(!read.is_finished());

        let mut acks = [0; 20];
        peer.read_exact(&mut acks).await.unwrap();
        assert_eq!(acks[..], [ack(), ack()].concat());
        assert_eq!(read.await.unwrap(), Ok(()));
        level.await.unwrap().unwrap();
        assert!(!driver.is_finished());
        drop(channel);
    })
    .await;
}

/// Disables its master once it has handled a fragment
struct DisablesAfterFragment(Arc<Mutex<Option<MasterChannel<DisablesAfterFragment>>>>);

impl ReadHandler for DisablesAfterFragment {
    async fn end_fragment(&mut self, _read_type: ReadType, _header: ResponseHeader) {
        let channel = self.0.lock().unwrap().take();
        if let Some(channel) = channel {
            channel.disable().await.unwrap();
        }
    }
}

impl MasterApplication for DisablesAfterFragment {
    type RequestReader = NoReader;
    type FileReader = NoReader;
}

// catches a master that goes from one command without acknowledgement to the next without a
// wait between them, where its driver takes handle messages: a disable queued while four such
// commands are due would be taken only once all four were written
#[tokio::test(start_paused = true)]
async fn a_disable_queued_ahead_of_commands_without_acknowledgement_lets_at_most_one_out() {
    watchdog(async {
        let (channel, mut task) = master();
        let (mut io, mut peer) = connection(1024);
        let driver = tokio::spawn(async move { task.run(&mut io, None).await });
        let slot = Arc::new(Mutex::new(Some(channel.clone())));
        let association = channel
            .add_association(
                endpoint(OUTSTATION),
                quiet(),
                DisablesAfterFragment(slot.clone()),
            )
            .await
            .unwrap();
        let read = association.clone();
        let read = tokio::spawn(async move { read.read(class_0()).await });
        expect_read(&mut peer).await;
        // four commands, which the master admits while the READ waits for its response
        let commands: Vec<_> = (0..4)
            .map(|_| {
                let association = association.clone();
                tokio::spawn(async move { association.operate_no_ack(crob()).await })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(10)).await;
        // the response, with no objects, whose handling queues the disable
        let response = segment_frame(
            0x44,
            MASTER,
            OUTSTATION,
            transport_header(true, true, 0),
            &[0xC0, 0x81, 0x00, 0x00],
        );
        peer.write_all(&response).await.unwrap();

        assert_eq!(driver.await.unwrap(), RunError::Stop(StopReason::Disable));
        assert_eq!(read.await.unwrap(), Ok(()));
        let mut written = 0_usize;
        for command in commands {
            if command.await.unwrap().is_ok() {
                written = written.saturating_add(1);
            }
        }
        assert!(
            written <= 1,
            "{written} commands went out after the disable"
        );
    })
    .await;
}

// catches a driver that writes a stalled reply under no race at all, so a shutdown waits for
// a peer that may never read
#[tokio::test(start_paused = true)]
async fn a_stalled_reply_is_cancelled_by_a_shutdown() {
    watchdog(async {
        let (channel, _peer, _read, driver) = stalled_ack_to_a_response().await;
        assert!(!driver.is_finished());
        channel.shutdown();
        // at once: nothing else ends a stalled write
        let stopped = tokio::time::timeout(Duration::from_millis(100), driver).await;
        assert_eq!(
            stopped.unwrap().unwrap(),
            RunError::Stop(StopReason::Shutdown)
        );
    })
    .await;
}

// catches a step that takes a queued handle message and returns without polling the master:
// while the queue stays ready the master would start nothing, here the startup request of an
// association added ahead of the queued messages, which would go out only once all of them were
// answered
#[tokio::test(start_paused = true)]
async fn a_ready_queue_does_not_hold_up_a_request_that_is_due() {
    watchdog(async {
        let (sender, mut task) = master_with_queue(Answers::COUNT + 1);
        // the association's startup disables unsolicited responses
        let (added, _) = Promise::one_shot();
        let add = MasterMsg::AddAssociation(
            endpoint(OUTSTATION),
            PhysAddr::NONE,
            AssociationConfig::default(),
            Box::new(null()),
            added,
        );
        sender.try_send_with(|| Message::Master(add)).unwrap();
        let answers = Answers::queue(&sender);
        let (mut io, mut peer) = connection(1024);
        let request = request_segment(OUTSTATION, true, true, 0, &disable_unsol_request(0));
        let mut received = vec![0; request.len()];
        let answered = run_beside(&mut task, &mut io, None, async {
            peer.read_exact(&mut received).await.unwrap();
            answers.answered.load(Ordering::Relaxed)
        })
        .await;
        assert_eq!(received, request);
        assert!(
            answered < Answers::COUNT,
            "the request went out after {answered} answers"
        );
    })
    .await;
}

/// Read the READ of class 0 with sequence 0 that the master sends the outstation
async fn expect_read(peer: &mut DuplexStream) {
    let request = request_segment(OUTSTATION, true, true, 0, &class_0_request(0));
    let mut received = vec![0; request.len()];
    peer.read_exact(&mut received).await.unwrap();
    assert_eq!(received, request);
}

/// An enabled master that logs nothing, and the handle that controls it
fn master<A: MasterApplication>() -> (MasterChannel<A>, MasterTask<A>) {
    let config = config();
    let (channel, messages) = MasterChannel::create(config.request_queue_size);
    let task = MasterTask::new(Enabled::Yes, LinkErrorMode::Close, config, messages);
    (channel, task)
}

/// An enabled master that logs nothing, and the sender of its handle queue, which holds `size`
/// messages
fn master_with_queue(
    size: usize,
) -> (RequestSender<Message<NullHandler>>, MasterTask<NullHandler>) {
    let (sender, messages) = request_queue(NonZeroUsize::new(size).unwrap());
    let task = MasterTask::new(Enabled::Yes, LinkErrorMode::Close, config(), messages);
    (sender, task)
}

fn config() -> MasterChannelConfig {
    MasterChannelConfig::new(MasterConfig::new(endpoint(MASTER)))
        .decode_level(DecodeLevel::nothing())
}

/// The master's side of a connection whose stream holds `capacity` unread bytes, and the peer's
fn connection(capacity: usize) -> (PhysLayer, DuplexStream) {
    let (local, peer) = tokio::io::duplex(capacity);
    (PhysLayer::duplex(local), peer)
}

/// Run `task` on `io`, starting with the header of `identity` if there is one, until `other`
/// finishes, and return what it returns. The run ending first fails the test
async fn run_beside<F: Future>(
    task: &mut MasterTask<NullHandler>,
    io: &mut PhysLayer,
    identity: Option<LinkIdentity>,
    other: F,
) -> F::Output {
    tokio::select! {
        err = task.run(io, identity) => panic!("the run ended: {err:?}"),
        output = other => output,
    }
}

/// A master with an association to the outstation, over a duplex that holds 15 unread bytes,
/// running a READ of class 0 whose response arrives in confirmed user data after a link reset,
/// so the master writes all of the first ACK and half of the second; returns the channel, the
/// peer, the READ's result and the run
async fn stalled_ack_to_a_response() -> (
    MasterChannel<NullHandler>,
    DuplexStream,
    JoinHandle<Result<(), TaskError>>,
    JoinHandle<RunError>,
) {
    let (channel, mut task) = master();
    let (mut io, mut peer) = connection(15);
    let driver = tokio::spawn(async move { task.run(&mut io, None).await });
    let association = channel
        .add_association(endpoint(OUTSTATION), quiet(), null())
        .await
        .unwrap();
    let read = tokio::spawn(async move { association.read(class_0()).await });

    let request = request_segment(OUTSTATION, true, true, 0, &class_0_request(0));
    let mut received = vec![0; request.len()];
    peer.read_exact(&mut received).await.unwrap();
    assert_eq!(received, request);
    // the response, after 1 s, with no objects
    tokio::time::sleep(Duration::from_secs(1)).await;
    let reset = link_frame(0x40, MASTER, OUTSTATION, &[]);
    let response = segment_frame(
        0x73,
        MASTER,
        OUTSTATION,
        transport_header(true, true, 0),
        &[0xC0, 0x81, 0x00, 0x00],
    );
    peer.write_all(&[reset, response].concat()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    (channel, peer, read, driver)
}

/// The master's ACK to the outstation
fn ack() -> Vec<u8> {
    link_frame(0x80, OUTSTATION, MASTER, &[])
}

/// Requests for the decode level queued for the master, which count their answers
struct Answers {
    answered: Arc<AtomicUsize>,
}

impl Answers {
    /// How many requests are queued
    const COUNT: usize = 512;

    /// Queue the requests through `sender`
    fn queue(sender: &RequestSender<Message<NullHandler>>) -> Self {
        let answered = Arc::new(AtomicUsize::new(0));
        for _ in 0..Self::COUNT {
            let answered = answered.clone();
            let promise = Promise::callback(move |_| {
                answered.fetch_add(1, Ordering::Relaxed);
            });
            sender
                .try_send_with(|| Message::Master(MasterMsg::GetDecodeLevel(promise)))
                .unwrap();
        }
        Self { answered }
    }
}
