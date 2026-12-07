// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use dnp3_core::driver::LinkIdentity;
use dnp3_core::master::{Master, StreamMasterSetup};

use super::driver::{Core, Driver};
use crate::link::LinkErrorMode;
use crate::master::messages::Message;
use crate::master::{MasterApplication, MasterChannelConfig};
use crate::phys::PhysLayer;
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// Thin Tokio driver wiring [`Master`] to a [`PhysLayer`] and the handles' messages.
pub(crate) struct MasterTask<A: MasterApplication> {
    core: Core<A>,
    driver: Driver<A>,
}

impl<A: MasterApplication> MasterTask<A> {
    /// A master on a stream with no associations yet, whose link layer treats a malformed frame
    /// as `error_mode` says
    pub(crate) fn new(
        initial_state: Enabled,
        error_mode: LinkErrorMode,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message<A>>,
    ) -> Self {
        let clock = TokioClock::new();
        let setup = StreamMasterSetup::new();
        let core = Master::stream(&config.master, setup, error_mode, clock.now());
        Self::with_core(initial_state, clock, core, config, messages)
    }

    /// A master running `core`, built at the time `clock` tells, on `clock`
    pub(crate) fn with_core(
        enabled: Enabled,
        clock: TokioClock,
        mut core: Core<A>,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message<A>>,
    ) -> Self {
        core.set_decode_level(config.decode_level.core());
        let driver = Driver::new(clock, messages, enabled, config.decode_level.physical);
        Self { core, driver }
    }

    pub(crate) fn enabled(&self) -> Enabled {
        self.driver.enabled()
    }

    /// Run a session of the master until an error or shutdown occurs, then end it: the task in
    /// progress fails with what stopped it, and the queued requests do too, unless the task's
    /// callbacks requested shutdown. Then the handles' queued requests fail first, and the
    /// associations' with `Shutdown`, an order that holds when this future runs to completion. A
    /// connection identified by the link `identity` it received first starts with its header.
    ///
    /// Dropping this future ends the session as shut down, as dropping the core's session does,
    /// except for a task whose input is being handled, its future awaiting an application
    /// callback: that future goes with it, so its requester is told only by its promise being
    /// dropped, and the application isn't told the task failed.
    pub(crate) async fn run(
        &mut self,
        io: &mut PhysLayer,
        identity: Option<LinkIdentity>,
    ) -> RunError {
        let Self { core, driver } = self;
        let mut session = core.begin_session(identity, driver.now_monotonic());
        let Err(err) = driver.communicate(io, &mut session).await;
        driver.end(session, err).await
    }

    /// Process received master messages while there is no session
    pub(crate) async fn process_next_message(&mut self) -> Result<(), StopReason> {
        self.driver.next_message(&mut self.core).await
    }

    /// True once shutdown is requested, or every handle is dropped
    pub(crate) fn is_shutdown(&self) -> bool {
        self.driver.is_shutdown()
    }

    /// An observer of the shutdown signal, for waits outside the session
    pub(crate) fn shutdown_listener(&self) -> ShutdownListener {
        self.driver.shutdown_listener()
    }

    /// End the task for good: drain the request queue, so every queued request fails. Between
    /// sessions the associations have none queued
    pub(crate) async fn finish(self) {
        self.driver.close_and_drain().await;
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::pin::pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::app::Variation;
    use crate::decode::DecodeLevel;
    use crate::master::messages::{MasterMsg, Message, RequestMsg};
    use crate::master::promise::Promise;
    use crate::master::tests::harness::link::{endpoint, request_segment, MASTER, OUTSTATION};
    use crate::master::tests::harness::requests::{
        class_0, class_0_request, disable_unsol_request,
    };
    use crate::master::{AssociationConfig, MasterChannel, MasterConfig, ReadRequest, TaskError};
    use crate::util::channel::request_queue;
    use crate::util::test_support::{
        link_frame, null, poll_once, quiet, segment_frame, transport_header, watchdog, NullHandler,
        MASTER_REPLY, MASTER_REQUEST, OUTSTATION_REQUEST,
    };

    fn stream() -> LinkErrorMode {
        LinkErrorMode::Close
    }

    // catches a driver that cancels a stalled link-layer reply for a handle message and writes it
    // again from its start when the request the message queues goes out, so the peer would get the
    // reply's first bytes twice. And one that writes anything after the request, such as the
    // request again
    #[tokio::test(start_paused = true)]
    async fn a_request_queued_while_a_reply_stalls_follows_the_whole_reply() {
        watchdog(async {
            let config = MasterChannelConfig::new(MasterConfig::new(endpoint(MASTER)))
                .decode_level(DecodeLevel::nothing());
            let (channel, messages) = MasterChannel::create(config.request_queue_size);
            let mut task = MasterTask::new(Enabled::Yes, stream(), config, messages);
            // the stream holds 4 bytes, so the reply stops part way while the peer doesn't read
            let (local, mut peer) = tokio::io::duplex(4);
            let mut io = PhysLayer::duplex(local);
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
                let more =
                    tokio::time::timeout(Duration::from_millis(100), peer.read(&mut byte)).await;
                assert!(more.is_err(), "unexpected {more:?}");
                received
            };
            let received = tokio::select! {
                err = task.run(&mut io, None) => panic!("the run ended: {err:?}"),
                received = peer_side => received,
            };
            assert_eq!(received[..], [MASTER_REPLY, MASTER_REQUEST].concat());
        })
        .await;
    }

    /// A master with an association to the outstation, over a duplex that holds 15 unread bytes,
    /// running a READ of class 0 whose response arrives in confirmed user data after a link reset,
    /// so the master writes all of the first ACK and half of the second; returns the channel, the
    /// peer, the READ's result and the run
    async fn stalled_ack_to_a_response() -> (
        MasterChannel<NullHandler>,
        tokio::io::DuplexStream,
        tokio::task::JoinHandle<Result<(), TaskError>>,
        tokio::task::JoinHandle<RunError>,
    ) {
        let config = MasterChannelConfig::new(MasterConfig::new(endpoint(MASTER)))
            .decode_level(DecodeLevel::nothing());
        let (channel, messages) = MasterChannel::create(config.request_queue_size);
        let mut task = MasterTask::new(Enabled::Yes, stream(), config, messages);
        let (local, mut peer) = tokio::io::duplex(15);
        let driver = tokio::spawn(async move {
            let mut io = PhysLayer::duplex(local);
            task.run(&mut io, None).await
        });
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
    // that loses it to a read arm that loses the race with the message, which would never
    // answer it
    #[tokio::test(start_paused = true)]
    async fn a_ready_message_and_a_startup_request_go_before_the_identifying_header() {
        watchdog(async {
            let (sender, messages) = request_queue(NonZeroUsize::MIN);
            let config = MasterChannelConfig::new(MasterConfig::new(endpoint(MASTER)))
                .decode_level(DecodeLevel::nothing());
            let mut task = MasterTask::new(Enabled::Yes, stream(), config, messages);
            // the association's startup disables unsolicited responses
            let (promise, _added) = Promise::one_shot();
            let add = MasterMsg::AddAssociation(
                endpoint(OUTSTATION),
                None,
                AssociationConfig::default(),
                Box::new(null()),
                promise,
            );
            sender.send(Message::Master(add)).await.unwrap();

            let (local, mut peer) = tokio::io::duplex(1024);
            let mut io = PhysLayer::duplex(local);
            let request = request_segment(OUTSTATION, true, true, 0, &disable_unsol_request(0));
            let expected = [request.as_slice(), &MASTER_REPLY].concat();
            let mut received = vec![0; expected.len()];
            tokio::select! {
                err = task.run(&mut io, Some(LinkIdentity::from_header(&OUTSTATION_REQUEST).unwrap())) => panic!("the run ended: {err:?}"),
                res = peer.read_exact(&mut received) => {
                    res.unwrap();
                }
            }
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
            const QUEUED: usize = 512;
            let config = MasterChannelConfig::new(MasterConfig::new(endpoint(MASTER)))
                .decode_level(DecodeLevel::nothing());
            let (sender, messages) = request_queue(NonZeroUsize::new(QUEUED).unwrap());
            let mut task = MasterTask::<NullHandler>::new(Enabled::Yes, stream(), config, messages);
            let answered = Arc::new(AtomicUsize::new(0));
            // how many were answered when the spawned task ran
            let seen = Arc::new(AtomicUsize::new(usize::MAX));
            for i in 0..QUEUED {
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
            let (local, _peer) = tokio::io::duplex(64);
            let mut io = PhysLayer::duplex(local);
            tokio::select! {
                err = task.run(&mut io, None) => panic!("the run ended: {err:?}"),
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
            assert_eq!(answered.load(Ordering::Relaxed), QUEUED);
            let seen = seen.load(Ordering::Relaxed);
            assert!(seen < QUEUED, "the spawned task ran after {seen} answers");
        })
        .await;
    }

    // catches a task boundary that drains the queue without spending the runtime's budget: a
    // queue that is long when a task ends without a write or a wait keeps every other task on
    // the worker waiting, here one the first answer spawns, until all of it is drained
    #[tokio::test(start_paused = true)]
    async fn a_task_boundary_lets_another_task_run_before_the_queue_is_drained() {
        watchdog(async {
            const QUEUED: usize = 512;
            let config = MasterChannelConfig::new(MasterConfig::new(endpoint(MASTER)))
                .decode_level(DecodeLevel::nothing());
            let (sender, messages) = request_queue(NonZeroUsize::new(QUEUED + 2).unwrap());
            let mut task = MasterTask::<NullHandler>::new(Enabled::Yes, stream(), config, messages);
            let (added, _) = Promise::one_shot();
            let add = MasterMsg::AddAssociation(
                endpoint(OUTSTATION),
                None,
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
            let answered = Arc::new(AtomicUsize::new(0));
            // how many were answered when the spawned task ran
            let seen = Arc::new(AtomicUsize::new(usize::MAX));
            for i in 0..QUEUED {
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
            let (local, _peer) = tokio::io::duplex(64);
            let mut io = PhysLayer::duplex(local);
            tokio::select! {
                err = task.run(&mut io, None) => panic!("the run ended: {err:?}"),
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
            assert_eq!(answered.load(Ordering::Relaxed), QUEUED);
            let seen = seen.load(Ordering::Relaxed);
            assert!(seen < QUEUED, "the spawned task ran after {seen} answers");
        })
        .await;
    }
}
