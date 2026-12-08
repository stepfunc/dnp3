// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The master's Tokio driver at the byte level: how it races a link-layer reply, the response
//! timeout and a shutdown, what goes before the header that identified a connection, and how a
//! ready handle queue shares the runtime

use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dnp3_core::driver::{LinkIdentity, PhysAddr};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::task::JoinHandle;

use super::task::MasterTask;
use crate::app::Variation;
use crate::decode::DecodeLevel;
use crate::link::LinkErrorMode;
use crate::master::messages::{MasterMsg, Message, RequestMsg};
use crate::master::promise::Promise;
use crate::master::tests::harness::link::{endpoint, request_segment, MASTER, OUTSTATION};
use crate::master::tests::harness::requests::{class_0, class_0_request, disable_unsol_request};
use crate::master::{
    AssociationConfig, MasterChannel, MasterChannelConfig, MasterConfig, ReadRequest, TaskError,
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

// catches a driver that drops a stalled reply for a handle message, so the message is
// processed before the reply is written; one that writes the reply again from its start;
// and one that goes back to the poll loop between the reply and the response it held up,
// where the queued removal of the association would fail the READ the response completes
#[tokio::test(start_paused = true)]
async fn a_stalled_ack_outlasts_a_handle_message_and_its_response_completes_the_read() {
    watchdog(async {
        let (channel, mut peer, read, driver) = stalled_ack_to_a_response().await;
        let other = channel.clone();
        let level = tokio::spawn(async move { other.get_decode_level().await });
        // processed before the response, it would fail the READ with the association removed
        channel
            .remove_association(endpoint(OUTSTATION))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!level.is_finished());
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

// catches a driver that doesn't race a stalled reply against the wait's deadline, so a peer
// that stops reading holds up the response timeout forever, or that goes on with the
// connection once the deadline cut the reply short
#[tokio::test(start_paused = true)]
async fn a_reply_still_stalled_at_the_deadline_ends_the_connection() {
    watchdog(async {
        let (_channel, _peer, read, driver) = stalled_ack_to_a_response().await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        let timed_out = RunError::Io(std::io::ErrorKind::TimedOut.into());
        assert_eq!(driver.await.unwrap(), timed_out);
        assert!(read.await.unwrap().is_err());
    })
    .await;
}

// catches a driver that checks the wait's deadline before the reply it races: a peer that
// reads the stalled reply just as the response timeout passes would lose a connection whose
// reply completes at once
#[tokio::test(start_paused = true)]
async fn a_reply_that_can_complete_when_the_deadline_passes_keeps_the_connection() {
    watchdog(async {
        // the READ goes out at once and times out 5 s later. This timer, set before the task's,
        // wakes this task first when the deadline passes
        let mut deadline = pin!(tokio::time::sleep(Duration::from_secs(5)));
        assert!(poll_once(deadline.as_mut()).is_pending());
        let (_channel, mut peer, read, driver) = stalled_ack_to_a_response().await;
        // the peer reads what the stalled ACKs left in the duplex as the deadline passes,
        // before the task runs again, so it sees both at once
        deadline.await;
        let mut written = [0; 15];
        peer.read_exact(&mut written).await.unwrap();

        let mut rest = [0; 5];
        peer.read_exact(&mut rest).await.unwrap();
        assert_eq!([&written[..], &rest[..]].concat(), [ack(), ack()].concat());
        assert_eq!(read.await.unwrap(), Ok(()));
        assert!(!driver.is_finished());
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
        // at once, not at the deadline, which would end the run too
        let stopped = tokio::time::timeout(Duration::from_millis(100), driver).await;
        assert_eq!(
            stopped.unwrap().unwrap(),
            RunError::Stop(StopReason::Shutdown)
        );
    })
    .await;
}

// catches a session that processes the header that identified its connection ahead of a
// handle message that is ready or a startup request, which would answer the header first, or
// that loses it to a receive side that loses the race with the message, which would never
// answer it
#[tokio::test(start_paused = true)]
async fn a_ready_message_and_a_startup_request_go_before_the_identifying_header() {
    watchdog(async {
        let (sender, mut task) = master_with_queue(1);
        // the association's startup disables unsolicited responses
        let (promise, _added) = Promise::one_shot();
        let add = MasterMsg::AddAssociation(
            endpoint(OUTSTATION),
            PhysAddr::NONE,
            AssociationConfig::default(),
            Box::new(null()),
            promise,
        );
        sender.send(Message::Master(add)).await.unwrap();

        let (mut io, mut peer) = connection(1024);
        let request = request_segment(OUTSTATION, true, true, 0, &disable_unsol_request(0));
        let expected = [request.as_slice(), &MASTER_REPLY].concat();
        let mut received = vec![0; expected.len()];
        let identity = LinkIdentity::from_header(&OUTSTATION_REQUEST).unwrap();
        run_beside(
            &mut task,
            &mut io,
            Some(identity),
            peer.read_exact(&mut received),
        )
        .await
        .unwrap();
        assert_eq!(received, expected);
        // and nothing else
        let mut byte = [0];
        assert!(poll_once(pin!(peer.read(&mut byte))).is_pending());
    })
    .await;
}

// catches a wait that takes a queued handle message without spending the runtime's budget:
// a queue that is always ready would keep every other task on the worker waiting, here one
// the first answer spawns, until the whole queue is drained
#[tokio::test(start_paused = true)]
async fn a_ready_queue_lets_another_task_run_before_it_is_drained() {
    watchdog(async {
        let (sender, mut task) = master_with_queue(Answers::COUNT);
        let answers = Answers::queue(&sender);
        let (mut io, _peer) = connection(64);
        run_beside(&mut task, &mut io, None, one_second()).await;
        answers.assert_another_task_ran_first();
    })
    .await;
}

// catches a task boundary that drains the queue without spending the runtime's budget: a
// queue that is long when a task ends without a write or a wait keeps every other task on
// the worker waiting, here one the first answer spawns, until all of it is drained
#[tokio::test(start_paused = true)]
async fn a_task_boundary_lets_another_task_run_before_the_queue_is_drained() {
    watchdog(async {
        let (sender, mut task) = master_with_queue(Answers::COUNT + 2);
        let (added, _) = Promise::one_shot();
        let add = MasterMsg::AddAssociation(
            endpoint(OUTSTATION),
            PhysAddr::NONE,
            quiet(),
            Box::new(null()),
            added,
        );
        sender.try_send_with(|| Message::Master(add)).unwrap();
        // a read the master can't format ends its task without a write or a wait, at a task
        // boundary that takes the messages queued behind it
        let (failed, _) = Promise::one_shot();
        let read = RequestMsg::Read(
            ReadRequest::new().add_all_objects(Variation::Group0(0)),
            failed,
        );
        sender
            .try_send_with(|| Message::Request(endpoint(OUTSTATION), read))
            .unwrap();
        let answers = Answers::queue(&sender);
        let (mut io, _peer) = connection(64);
        run_beside(&mut task, &mut io, None, one_second()).await;
        answers.assert_another_task_ran_first();
    })
    .await;
}

/// An enabled master that logs nothing, and the handle that controls it
fn master() -> (MasterChannel<NullHandler>, MasterTask<NullHandler>) {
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

async fn one_second() {
    tokio::time::sleep(Duration::from_secs(1)).await;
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

/// Requests for the decode level queued for the master, the first of whose answers spawns a task
/// that records how many were answered when it runs
struct Answers {
    answered: Arc<AtomicUsize>,
    /// how many were answered when the spawned task ran
    seen: Arc<AtomicUsize>,
}

impl Answers {
    /// How many requests are queued: enough that answering them all at once would run the
    /// runtime's budget out
    const COUNT: usize = 512;

    /// Queue the requests through `sender`
    fn queue(sender: &RequestSender<Message<NullHandler>>) -> Self {
        let answered = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(AtomicUsize::new(usize::MAX));
        for i in 0..Self::COUNT {
            let (answered, seen) = (answered.clone(), seen.clone());
            let promise = Promise::callback(move |_| {
                answered.fetch_add(1, Ordering::Relaxed);
                if i == 0 {
                    tokio::spawn(async move {
                        seen.store(answered.load(Ordering::Relaxed), Ordering::Relaxed);
                    });
                }
            });
            sender
                .try_send_with(|| Message::Master(MasterMsg::GetDecodeLevel(promise)))
                .unwrap();
        }
        Self { answered, seen }
    }

    /// Every request was answered, and the spawned task ran before the last of them was
    fn assert_another_task_ran_first(self) {
        assert_eq!(self.answered.load(Ordering::Relaxed), Self::COUNT);
        let seen = self.seen.load(Ordering::Relaxed);
        assert!(
            seen < Self::COUNT,
            "the spawned task ran after {seen} answers"
        );
    }
}
