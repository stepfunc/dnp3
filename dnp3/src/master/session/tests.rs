// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The master's Tokio driver at the byte level: that a link-layer reply whose write stalls is
//! written whole however long that takes, unless a disable, a shutdown or the write timeout ends
//! it, that neither a ready handle queue nor a peer that keeps the connection readable holds up
//! the other or the master, that a response which arrived by its deadline is read, and that a run
//! of commands without acknowledgement doesn't hold up a disable

use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dnp3_core::decode::DecodeLevel as CoreDecodeLevel;
use dnp3_core::driver::{IoFault, LinkIdentity, PhysAddr};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::task::JoinHandle;

use super::task::MasterRunner;
use crate::app::{FunctionCode, Period, ResponseHeader};
use crate::decode::{
    AppDecodeLevel, DecodeLevel, LinkDecodeLevel, PhysDecodeLevel, TransportDecodeLevel,
};
use crate::link::LinkErrorMode;
use crate::master::messages::{MasterMsg, Message, RequestMsg};
use crate::master::poll::PollMsg;
use crate::master::promise::Promise;
use crate::master::tests::harness::link::{endpoint, request_segment, MASTER, OUTSTATION};
use crate::master::tests::harness::requests::{
    class_0, class_0_request, crob, disable_unsol_request, forty_crobs, forty_crobs_request,
};
use crate::master::tests::harness::{call_task, NOBODY};
use crate::master::{
    AssociationConfig, MasterApplication, MasterChannel, MasterChannelConfig, MasterConfig,
    NoReader, PollErrorKind, ReadAction, ReadHandler, ReadRequest, ReadType, TaskError,
    TaskErrorKind,
};
use crate::phys::PhysLayer;
use crate::util::channel::RequestSender;
use crate::util::lifecycle::{RunError, StopReason};
use crate::util::test_support::{
    link_frame, null, poll_once, quiet, sees_close, segment_frame, transport_header, watchdog,
    NullHandler, MASTER_REPLY, MASTER_REQUEST, OUTSTATION_REQUEST,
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
        let (io, mut peer) = connection(4);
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
        let received = run_beside(&mut task, io, None, peer_side).await;
        assert_eq!(received[..], [MASTER_REPLY, MASTER_REQUEST].concat());
    })
    .await;
}

// catches a driver that cuts a stalled reply short, for a handle message, a new decode level or when
// the response timeout passes, which the stall outlasts: going on with the connection would leave the peer
// with part of the reply, or with its first bytes twice once it's written again, and ending it
// would fail the READ. And one that loses the response the reply's frame carried, which was read
// in time
#[tokio::test(start_paused = true)]
async fn a_stalled_ack_outlasts_a_handle_message_and_its_response_completes_the_read() {
    watchdog(async {
        let (channel, mut peer, read, driver) = stalled_ack_to_a_response().await;
        let other = channel.clone();
        let answer = tokio::spawn(async move { call_task(&other).await });
        channel.set_decode_level(AppDecodeLevel::Header.into());
        // the READ's response would have timed out 5 s after it went out
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert!(!read.is_finished());

        let mut acks = [0; 20];
        peer.read_exact(&mut acks).await.unwrap();
        assert_eq!(acks[..], [ack(), ack()].concat());
        assert_eq!(read.await.unwrap(), Ok(()));
        assert_eq!(answer.await.unwrap(), PollErrorKind::NoSuchAssociation);
        assert!(!driver.is_finished());
        drop(channel);
    })
    .await;
}

/// Disables its master once it has handled a fragment
struct DisablesAfterFragment(Arc<Mutex<Option<MasterChannel<DisablesAfterFragment>>>>);

impl ReadHandler for DisablesAfterFragment {
    async fn end_fragment(&mut self, _read_type: ReadType, _header: ResponseHeader) -> ReadAction {
        let channel = self.0.lock().unwrap().take();
        if let Some(channel) = channel {
            channel.disable();
        }
        ReadAction::Continue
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
        let (io, mut peer) = connection(1024);
        let driver = tokio::spawn(async move { task.run(io, None).await });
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

// catches a driver that writes a stalled reply under no race at all, or one that only a shutdown
// ends, so a disable waits for a peer that may never read
#[tokio::test(start_paused = true)]
async fn a_stalled_reply_is_cancelled_by_a_shutdown_and_a_disable() {
    for expected in [StopReason::Shutdown, StopReason::Disable] {
        watchdog(async move {
            let (channel, _peer, _read, driver) = stalled_ack_to_a_response().await;
            assert!(!driver.is_finished());
            match expected {
                StopReason::Shutdown => channel.shutdown(),
                StopReason::Disable => channel.disable(),
            }
            // at once: nothing else ends a stalled write before its timeout
            let stopped = tokio::time::timeout(Duration::from_millis(100), driver).await;
            assert_eq!(stopped.unwrap().unwrap(), RunError::Stop(expected));
        })
        .await;
    }
}

// catches a disable that reaches the master as a message in the handles' queue: with the queue
// full it couldn't be sent, and a master whose write has stalled takes no messages, so the
// disable would wait for a peer that may never read
#[tokio::test(start_paused = true)]
async fn a_disable_stops_a_stalled_write_while_the_handle_queue_is_full() {
    watchdog(async {
        let (channel, _peer, _read, driver) = stalled_ack_to_a_response().await;
        let sender = &channel.inner().sender;
        let fill = || Message::Master(MasterMsg::RemoveAssociation(endpoint(NOBODY)));
        while sender.try_send_with(fill).is_ok() {}
        assert!(!driver.is_finished());

        channel.disable();
        let stopped = tokio::time::timeout(Duration::from_millis(100), driver).await;
        assert_eq!(
            stopped.unwrap().unwrap(),
            RunError::Stop(StopReason::Disable)
        );
    })
    .await;
}

// catches a master whose write timeout isn't the one its channel was configured with, and a write
// with no timeout, which a peer that stops reading stalls for as long as the connection lasts
#[tokio::test(start_paused = true)]
async fn a_write_stalled_past_the_configured_write_timeout_ends_the_run_as_an_io_error() {
    let limit = Duration::from_secs(2);
    let config = config().write_timeout(Period::saturating(limit));
    watchdog(expect_a_stalled_write_to_end_the_run_after(config, limit)).await;
}

/// Catches a change to the default write timeout of 30 seconds
#[tokio::test(start_paused = true)]
async fn the_default_write_timeout_is_thirty_seconds() {
    watchdog(expect_a_stalled_write_to_end_the_run_after(
        config(),
        Duration::from_secs(30),
    ))
    .await;
}

/// Run a master with `config` whose first write stalls, and expect the run to end with a timed
/// out write `limit` after it began
async fn expect_a_stalled_write_to_end_the_run_after(config: MasterChannelConfig, limit: Duration) {
    let (channel, mut task) = master_with::<NullHandler>(config);
    // smaller than a link status request, so the write stalls on a peer that reads nothing
    let (io, _peer) = connection(4);
    let driver = tokio::spawn(async move { task.run(io, None).await });
    let association = channel
        .add_association(endpoint(OUTSTATION), quiet(), null())
        .await
        .unwrap();
    let started = tokio::time::Instant::now();
    let check = tokio::spawn(async move { association.check_link_status().await });

    let timed_out = IoFault::from(std::io::ErrorKind::TimedOut);
    assert_eq!(driver.await.unwrap(), RunError::Io(timed_out));
    assert_eq!(started.elapsed(), limit);
    assert_eq!(
        check.await.unwrap().map_err(|err| err.kind()),
        Err(TaskErrorKind::NoConnection)
    );
}

/// How a running session is ended
#[derive(Copy, Clone, Debug)]
enum Ending {
    /// the peer sends something that isn't a link frame
    LinkFault,
    /// the peer finishes writing, and still reads
    EndOfFile,
    Disable,
    Shutdown,
    /// the task that runs it is dropped, as when its runtime shuts down
    Drop,
}

// catches a session that, however it ends, fails the task in progress or a queued request with its
// connection still open: a slow callback would keep the peer from seeing the close
#[tokio::test(start_paused = true)]
async fn a_session_closes_its_connection_before_its_requests_fail() {
    use Ending::{Disable, Drop, EndOfFile, LinkFault, Shutdown};
    for ending in [LinkFault, EndOfFile, Disable, Shutdown, Drop] {
        watchdog(async move {
            let (channel, mut task) = master::<NullHandler>();
            let (io, peer) = connection(1024);
            let driver = tokio::spawn(async move { task.run(io, None).await });
            let association = channel
                .add_association(endpoint(OUTSTATION), quiet(), null())
                .await
                .unwrap();
            let peer = Arc::new(Mutex::new(peer));
            let (seen, mut closed) = tokio::sync::mpsc::unbounded_channel();
            for _ in 0..2 {
                let (peer, seen) = (peer.clone(), seen.clone());
                let promise = Promise::callback(move |result: Result<(), TaskError>| {
                    seen.send((result.is_err(), sees_close(&peer))).unwrap();
                });
                let read = RequestMsg::Read(class_0(), promise);
                association.send_request(read).await.unwrap();
            }
            // the master writes the first READ, and queues the second
            tokio::time::sleep(Duration::from_millis(10)).await;

            match ending {
                LinkFault => {
                    let sent = poll_once(pin!(peer.lock().unwrap().write_all(&[0; 10])));
                    assert!(sent.is_ready());
                }
                EndOfFile => {
                    assert!(poll_once(pin!(peer.lock().unwrap().shutdown())).is_ready());
                }
                Disable => channel.disable(),
                Shutdown => channel.shutdown(),
                Drop => driver.abort(),
            }
            if let Err(err) = driver.await {
                assert!(err.is_cancelled(), "{err}");
            }
            for _ in 0..2 {
                assert_eq!(closed.try_recv(), Ok((true, true)), "{ending:?}");
            }
        })
        .await;
    }
}

// catches a write timeout that covers a whole transmission instead of each write: here the three
// frames of a request each take 3 s of a 5 s timeout
#[tokio::test(start_paused = true)]
async fn each_frame_of_a_transmission_has_the_write_timeout_to_itself() {
    watchdog(async {
        let limit = Period::from_secs(5);
        let (channel, mut task) = master_with::<NullHandler>(config().write_timeout(limit));
        // smaller than any of the frames, so each write completes only once the peer reads it
        let (io, mut peer) = connection(16);
        let driver = tokio::spawn(async move { task.run(io, None).await });
        let association = channel
            .add_association(endpoint(OUTSTATION), quiet(), null())
            .await
            .unwrap();
        let command = tokio::spawn(async move { association.operate_no_ack(forty_crobs()).await });

        let started = tokio::time::Instant::now();
        let request = forty_crobs_request(FunctionCode::DirectOperateNoResponse);
        let segments = [
            (true, false, 0, &request[..249]),
            (false, false, 1, &request[249..498]),
            (false, true, 2, &request[498..]),
        ];
        for (fir, fin, seq, data) in segments {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let frame = request_segment(OUTSTATION, fir, fin, seq, data);
            let mut received = vec![0; frame.len()];
            peer.read_exact(&mut received).await.unwrap();
            assert_eq!(received, frame);
        }
        assert_eq!(command.await.unwrap(), Ok(()));
        assert_eq!(started.elapsed(), Duration::from_secs(9));
        assert!(!driver.is_finished());
        drop(channel);
    })
    .await;
}

// catches a wait that takes the handles' messages before it reads: while the queue stays ready
// the master wouldn't read, here the response to its READ, which would complete only once every
// queued message was answered
#[tokio::test(start_paused = true)]
async fn a_ready_queue_does_not_hold_up_a_response_that_is_readable() {
    watchdog(async {
        let (channel, mut task) = master_with::<NullHandler>(
            config().request_queue_size(NonZeroUsize::new(Answers::COUNT + 2).unwrap()),
        );
        let (io, mut peer) = connection(1024);
        let answered = run_beside(&mut task, io, None, async {
            let association = channel
                .add_association(endpoint(OUTSTATION), quiet(), null())
                .await
                .unwrap();
            let read = tokio::spawn(async move { association.read(class_0()).await });
            expect_read(&mut peer).await;
            // both are ready when the master next waits: the response and the queue
            let answers = Answers::queue(&channel.inner().sender);
            peer.write_all(&empty_response_frame()).await.unwrap();
            assert_eq!(read.await.unwrap(), Ok(()));
            answers.answered.load(Ordering::Relaxed)
        })
        .await;
        assert!(
            answered < Answers::COUNT,
            "the response was read after {answered} answers"
        );
    })
    .await;
}

// catches a wait that takes no message while there is something to read: a peer that keeps the
// connection readable would hold off every handle call. The peer writes far more than one read
// takes, and the association a queued message adds must send its startup request before the
// master has replied to all of it
#[tokio::test(start_paused = true)]
async fn a_peer_that_keeps_the_connection_readable_does_not_hold_up_a_handle_message() {
    watchdog(async {
        const REQUESTS: usize = 2048;
        let queue = NonZeroUsize::new(1).unwrap();
        let (channel, mut task) = master_with(config().request_queue_size(queue));
        let sender = &channel.inner().sender;
        let (io, mut peer) = connection(1_048_576);
        peer.write_all(&OUTSTATION_REQUEST.repeat(REQUESTS))
            .await
            .unwrap();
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

        let request = request_segment(OUTSTATION, true, true, 0, &disable_unsol_request(0));
        let mut buffer = vec![0; 4096];
        let replies = run_beside(&mut task, io, None, async {
            let mut received = Vec::new();
            loop {
                let count = peer.read(&mut buffer).await.unwrap();
                received.extend_from_slice(&buffer[..count]);
                if let Some(replies) = replies_before(&received, &request) {
                    return replies;
                }
            }
        })
        .await;
        assert!(
            replies < REQUESTS,
            "the handle message was taken after {replies} replies"
        );
    })
    .await;
}

// catches a wait that looks at the deadline before it reads: a response that is readable when
// the master wakes at its response timeout would be failed as late, though it arrived in time.
// The peer's side is polled first, so the response is written before the master looks
#[tokio::test(start_paused = true)]
async fn a_response_readable_at_its_deadline_is_read() {
    watchdog(async {
        let timeout = Duration::from_millis(500);
        let (channel, mut task) = master::<NullHandler>();
        let (io, mut peer) = connection(1024);
        let peer_side = async {
            let config = quiet().response_timeout(Period::saturating(timeout));
            let association = channel
                .add_association(endpoint(OUTSTATION), config, null())
                .await
                .unwrap();
            let read = tokio::spawn(async move { association.read(class_0()).await });
            expect_read(&mut peer).await;
            tokio::time::sleep(timeout).await;
            peer.write_all(&empty_response_frame()).await.unwrap();
            read.await.unwrap()
        };
        let result = tokio::select! {
            biased;
            result = peer_side => result,
            err = task.run(io, None) => panic!("the run ended: {err:?}"),
        };
        assert_eq!(result, Ok(()));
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
        let queue = NonZeroUsize::new(Answers::COUNT + 1).unwrap();
        let (channel, mut task) = master_with(config().request_queue_size(queue));
        let sender = &channel.inner().sender;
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
        let answers = Answers::queue(sender);
        let (io, mut peer) = connection(1024);
        let request = request_segment(OUTSTATION, true, true, 0, &disable_unsol_request(0));
        let mut received = vec![0; request.len()];
        let answered = run_beside(&mut task, io, None, async {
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
fn master<A: MasterApplication>() -> (MasterChannel<A>, MasterRunner<A>) {
    master_with(config())
}

/// An enabled master with `config`, and the handle that controls it
fn master_with<A: MasterApplication>(
    config: MasterChannelConfig,
) -> (MasterChannel<A>, MasterRunner<A>) {
    let (channel, messages) = MasterChannel::create(&config);
    channel.enable();
    let task = MasterRunner::new(LinkErrorMode::Close, config, messages);
    (channel, task)
}

// catches a master that logs at a default level instead of the configured one until a handle sets
// one, one that a level set while it sleeps doesn't wake, one that applies a level set earlier than
// the last, and one that passes on only part of the level. Only the core's part can be read back
#[tokio::test(start_paused = true)]
async fn an_idle_master_applies_the_decode_level_last_set() {
    watchdog(async {
        let (channel, mut task) =
            master_with::<NullHandler>(config().decode_level(AppDecodeLevel::Header.into()));
        let settle = || tokio::time::sleep(Duration::from_millis(10));
        let (io, _peer) = connection(16);
        run_beside(&mut task, io, None, settle()).await;
        assert_eq!(
            task.core_level(),
            CoreDecodeLevel {
                application: AppDecodeLevel::Header,
                transport: TransportDecodeLevel::Nothing,
                link: LinkDecodeLevel::Nothing,
            }
        );

        let last = DecodeLevel::new(
            AppDecodeLevel::ObjectHeaders,
            TransportDecodeLevel::Header,
            LinkDecodeLevel::Payload,
            PhysDecodeLevel::Data,
        );
        let (io, _peer) = connection(16);
        run_beside(&mut task, io, None, async {
            // the task sleeps before the levels are set, so only the levels can wake it
            settle().await;
            channel.set_decode_level(AppDecodeLevel::ObjectValues.into());
            channel.set_decode_level(last);
            assert_eq!(channel.get_decode_level(), last);
            settle().await;
        })
        .await;
        assert_eq!(
            task.core_level(),
            CoreDecodeLevel {
                application: AppDecodeLevel::ObjectHeaders,
                transport: TransportDecodeLevel::Header,
                link: LinkDecodeLevel::Payload,
            }
        );
    })
    .await;
}

// catches a wait that looks for a new decode level before it reads: the next step would find the
// deadline passed, and time out a request whose response is in the socket
#[tokio::test(start_paused = true)]
async fn a_response_that_arrives_with_a_new_level_at_its_deadline_counts() {
    watchdog(async {
        let (channel, mut task) = master();
        let (io, mut peer) = connection(1024);
        let result = run_beside(&mut task, io, None, async {
            let association = channel
                .add_association(endpoint(OUTSTATION), quiet(), null())
                .await
                .unwrap();
            let read = tokio::spawn(async move { association.read(class_0()).await });
            expect_read(&mut peer).await;
            // the default response timeout. This is polled before the run, which then finds the
            // response, the level and the deadline at once
            tokio::time::sleep(Duration::from_secs(5)).await;
            channel.set_decode_level(AppDecodeLevel::Header.into());
            peer.write_all(&empty_response_frame()).await.unwrap();
            read.await.unwrap()
        })
        .await;
        assert_eq!(result, Ok(()));
    })
    .await;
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
///
/// `other` is polled first. Both share one Tokio task and so one coop budget, which the run can
/// spend in a single poll while it answers queued messages. Polled second, `other` could find
/// the budget spent and stay pending on something already done, and with a random order it would
/// see that only after a random number of the run's polls: a count it took then would be random
async fn run_beside<F: Future>(
    task: &mut MasterRunner<NullHandler>,
    io: PhysLayer,
    identity: Option<LinkIdentity>,
    other: F,
) -> F::Output {
    tokio::select! {
        biased;
        output = other => output,
        err = task.run(io, identity) => panic!("the run ended: {err:?}"),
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
    let (io, mut peer) = connection(15);
    let driver = tokio::spawn(async move { task.run(io, None).await });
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

/// The frame of a response to the master with sequence 0 and no objects, in unconfirmed user data
fn empty_response_frame() -> Vec<u8> {
    segment_frame(
        0x44,
        MASTER,
        OUTSTATION,
        transport_header(true, true, 0),
        &[0xC0, 0x81, 0x00, 0x00],
    )
}

/// How many link replies the master wrote before `request`, once `received` holds all of it
fn replies_before(received: &[u8], request: &[u8]) -> Option<usize> {
    let (frames, tail) = received.as_chunks::<10>();
    let replies = frames
        .iter()
        .take_while(|frame| **frame == MASTER_REPLY)
        .count();
    let rest = frames.iter().skip(replies).flatten().chain(tail);
    rest.take(request.len()).eq(request).then_some(replies)
}

/// The master's ACK to the outstation
fn ack() -> Vec<u8> {
    link_frame(0x80, OUTSTATION, MASTER, &[])
}

/// Calls queued for the master that change nothing, which count their answers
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
                .try_send_with(|| {
                    let period = Period::from_secs(1);
                    let add = PollMsg::Add(endpoint(NOBODY), ReadRequest::new(), period, promise);
                    Message::Poll(add)
                })
                .unwrap();
        }
        Self { answered }
    }
}
