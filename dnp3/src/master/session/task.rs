// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::mem::DropGuard;

use dnp3_core::driver::{EndReason, LinkIdentity, MonotonicTime, Now, Output, ReadStep, Transmit};
use dnp3_core::master::{Complete, EmptyResponseFunction, Master, StreamMasterSetup};
use tokio::task::coop::consume_budget;

use crate::decode::{DecodeLevel, PhysDecodeLevel};
use crate::link::{EndpointAddress, LinkErrorMode};
use crate::master::messages::{MasterMsg, Message, RequestMsg};
use crate::master::poll::PollMsg;
use crate::master::promise::PromiseFamily;
use crate::master::{MasterApplication, MasterChannelConfig};
use crate::phys::PhysLayer;
use crate::session::io::{read_into, reply_timed_out, write_frames, write_reply};
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// The core the driver runs, whose requesters wait on promises
type Core<A> = Master<A, PromiseFamily>;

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
        Self {
            core,
            driver: Driver {
                clock,
                control: TaskControl {
                    messages,
                    enabled,
                    physical: config.decode_level.physical,
                },
            },
        }
    }

    pub(crate) fn enabled(&self) -> Enabled {
        self.driver.control.enabled
    }

    /// Run a session of the master until an error or shutdown occurs, then fail the task in
    /// progress with it, and end the session unless it was shut down, which [`Self::finish`]
    /// does. A connection identified by the link `identity` it received first starts with its
    /// header.
    ///
    /// Dropping this future drops the task in progress without notifying its association, so its
    /// requester sees what a dropped promise or file reader reports.
    pub(crate) async fn run(
        &mut self,
        io: &mut PhysLayer,
        identity: Option<LinkIdentity>,
    ) -> RunError {
        let mut task = DropGuard::new(self, Self::abandon);
        let Self { core, driver } = &mut **task;
        core.begin_session(identity, driver.clock.now());
        loop {
            // a write or a wait sees a shutdown, but a task can end without either (a request
            // that can't be formatted), and tasks that keep doing so would never reach them
            if let Err(err) = driver.check_shutdown() {
                return driver.end(core, err);
            }
            if let Err(err) = driver.step(io, core).await {
                return driver.end(core, err);
            }
            // a step can complete without waiting, as when it takes a queued handle message, so
            // a queue that stays ready would keep other tasks on the worker from running
            consume_budget().await;
        }
    }

    /// Drop the task in progress without reporting it, and stop communicating
    fn abandon(&mut self) {
        self.core.abandon();
    }

    /// Process received master messages while there is no session
    pub(crate) async fn process_next_message(&mut self) -> Result<(), StopReason> {
        self.driver
            .control
            .next_message(&mut self.core, self.driver.clock)
            .await
    }

    /// True once shutdown is requested, or every handle is dropped
    pub(crate) fn is_shutdown(&self) -> bool {
        self.driver.control.messages.is_shutdown()
    }

    /// An observer of the shutdown signal, for waits outside the session
    pub(crate) fn shutdown_listener(&self) -> ShutdownListener {
        self.driver.control.messages.listener()
    }

    /// End the task for good: drain the request queue, so every queued request fails, then end
    /// the session with `Shutdown`, which fails the associations' requests with it
    ///
    /// Callers run nothing that can reach user code, including logging, between the session
    /// stopping with `Shutdown` and this call.
    pub(crate) async fn finish(self) {
        let Self { mut core, driver } = self;
        driver.control.messages.close_and_drain().await;
        core.end_session(EndReason::Shutdown, driver.clock.now());
    }
}

/// Tokio clock and handle control owned separately from [`Master`] so transmit and wait steps
/// can run while borrows into the core are live.
struct Driver<A: MasterApplication> {
    clock: TokioClock,
    control: TaskControl<A>,
}

impl<A: MasterApplication> Driver<A> {
    /// Fail the task in progress with `err`, then the queued work, unless the task's callbacks
    /// requested shutdown: then report it instead, so the connection doesn't retry, and leave the
    /// queued work to `finish`, which drains the handle queue first
    fn end(&mut self, core: &mut Core<A>, err: RunError) -> RunError {
        let now = self.clock.now();
        core.fail_active(err.into(), now);
        if let Err(shutdown) = self.check_shutdown() {
            return shutdown;
        }
        core.end_session(err.into(), now);
        err
    }

    fn check_shutdown(&self) -> Result<(), RunError> {
        if self.control.messages.is_shutdown() {
            return Err(RunError::Stop(StopReason::Shutdown));
        }
        Ok(())
    }

    /// The time to pass the core
    fn now(&self) -> Now {
        self.clock.read()
    }

    /// Poll the core, and write what it offers, or run its read arm until the next handle
    /// message, the deadline, or input, and process what comes first
    async fn step(&mut self, io: &mut PhysLayer, core: &mut Core<A>) -> Result<(), RunError> {
        let (mut read, deadline) = match core.poll(self.now()) {
            Output::Transmit { tx, .. } => return self.transmit(io, tx).await,
            Output::Wait { read, deadline, .. } => (read, deadline),
            // tasks that keep ending without a write or a wait never reach the wait's handle
            // messages, so take the ones already queued here
            Output::Repoll { .. } => {
                return Ok(self.control.process_queued(core, self.clock).await?);
            }
        };
        // a message already queued, a requested shutdown, and a deadline already passed go
        // before anything the read arm holds, such as the identifying header a connection starts
        // with. The deadline check matters only if the clock moved since the poll
        if let Some(message) = self.control.messages.try_receive()? {
            return Ok(self.control.process(message, core, self.clock.now())?);
        }
        if self.clock.has_passed(deadline) {
            return Ok(());
        }
        let level = self.control.physical;
        loop {
            read = match read.step() {
                // a reply is finished before anything else: only a shutdown, or its wait's
                // deadline, ends it, and either ends the connection, so a write cut short is never
                // followed by another. The write goes before the deadline, so a deadline that
                // passed while reading doesn't end a connection whose reply completes at once
                ReadStep::Reply { reply, .. } => tokio::select! {
                    biased;
                    _ = self.control.messages.wait_for_shutdown() => {
                        return Err(RunError::Stop(StopReason::Shutdown));
                    }
                    res = write_reply(io, level, reply) => res?,
                    _ = self.clock.sleep_until(deadline) => return Err(reply_timed_out()),
                },
                // biased, so a handle message, and with it a shutdown, wins over input or a
                // deadline. A dropped read loses nothing: what was read stays in the core
                ReadStep::Read { read, .. } => tokio::select! {
                    biased;
                    res = self.control.messages.receive() => {
                        let message = res.map_err(StopReason::from)?;
                        return Ok(self.control.process(message, core, self.clock.now())?);
                    }
                    _ = self.clock.sleep_until(deadline) => return Ok(()),
                    res = read_into(io, level, read) => res?,
                },
                // the time is read as the read arm hands the input over, before it's parsed and
                // logged, so the time a response arrived, which a time sync measures a round trip
                // with, doesn't include the time taken to parse it
                ReadStep::Input { input, .. } => {
                    input.handle(self.now()).await;
                    return Ok(());
                }
                ReadStep::Close { fault, .. } => return Err(fault.into()),
            };
        }
    }

    /// Write the transmission whose first bytes `tx` offers
    async fn transmit(
        &mut self,
        io: &mut PhysLayer,
        tx: Transmit<'_, Core<A>>,
    ) -> Result<(), RunError> {
        // a write can block on a peer that stops reading. Unlike the outstation's, it can't process
        // other handle messages: the transmission borrows the core, and with it the associations
        // they update. Biased, so a shutdown already requested writes nothing. One race covers all
        // the bytes of a transmission, a link-layer reply that goes ahead of it included: they
        // only continue what was formatted, and never reach the scheduler. The core formatted and
        // logged the first frame before this race, so a shutdown requested from the task's start
        // callback leaves TX logs of a frame never written. A written frame starts the core's
        // timers, which read no wall time
        let level = self.control.physical;
        let clock = self.clock;
        let write_result = tokio::select! {
            biased;
            _ = self.control.messages.wait_for_shutdown() => {
                return Err(RunError::Stop(StopReason::Shutdown));
            }
            res = write_frames(io, level, move || Now::new(clock.now(), None), tx) => res,
        };
        write_result?;
        Ok(())
    }
}

/// Handle-driven control state kept separate from I/O so `tokio::select!` can borrow it alongside
/// reads and writes.
struct TaskControl<A: MasterApplication> {
    messages: RequestReceiver<Message<A>>,
    enabled: Enabled,
    /// the level physical I/O logs at; the core keeps the levels of the other layers
    physical: PhysDecodeLevel,
}

impl<A: MasterApplication> TaskControl<A> {
    /// Receive and process the next handle message, at the time it's received on `clock`
    async fn next_message(
        &mut self,
        core: &mut Core<A>,
        clock: TokioClock,
    ) -> Result<(), StopReason> {
        let message = self.messages.receive().await?;
        self.process(message, core, clock.now())
    }

    /// Process the handle messages queued now without waiting, during a session, each at the time
    /// it's received on `clock`. Those queued meanwhile wait, so handles that keep sending can't
    /// hold up the tasks
    ///
    /// Each message spends the cooperative budget, so a long queue doesn't keep other tasks on
    /// the worker from running, such as one a completion it runs makes ready
    async fn process_queued(
        &mut self,
        core: &mut Core<A>,
        clock: TokioClock,
    ) -> Result<(), StopReason> {
        for _ in 0..self.messages.queued() {
            let Some(message) = self.messages.try_receive()? else {
                return Ok(());
            };
            self.process(message, core, clock.now())?;
            consume_budget().await;
        }
        Ok(())
    }

    /// Process a handle message received `now`. Disabling communication returns
    /// [`StopReason::Disable`], as the outstation's does: it stops a session, and a caller waiting
    /// between sessions decides what it means there
    fn process(
        &mut self,
        message: Message<A>,
        core: &mut Core<A>,
        now: MonotonicTime,
    ) -> Result<(), StopReason> {
        match message {
            Message::Master(msg) => self.process_master_message(msg, core, now)?,
            Message::Request(address, request) => process_request(core, address, request),
            Message::Poll(msg) => process_poll_message(msg, core, now),
        }
        Ok(())
    }

    fn process_master_message(
        &mut self,
        msg: MasterMsg<A>,
        core: &mut Core<A>,
        now: MonotonicTime,
    ) -> Result<(), StopReason> {
        match msg {
            MasterMsg::EnableCommunication(enabled) => {
                self.enabled = enabled;
                match enabled {
                    Enabled::Yes => tracing::info!("communication enabled"),
                    Enabled::No => {
                        tracing::info!("communication disabled");
                        return Err(StopReason::Disable);
                    }
                }
            }
            MasterMsg::AddAssociation(address, destination, config, app, promise) => {
                promise.complete(core.add_association(address, destination, config, *app, now));
            }
            MasterMsg::RemoveAssociation(address) => {
                // the driver has no use for the application
                core.remove_association(address);
            }
            MasterMsg::SetDecodeLevel(level) => {
                self.physical = level.physical;
                core.set_decode_level(level.core());
            }
            MasterMsg::GetDecodeLevel(promise) => {
                promise.complete(Ok(DecodeLevel::from_parts(
                    core.decode_level(),
                    self.physical,
                )));
            }
        }
        Ok(())
    }
}

/// Pass a request to the core's method for its kind. The core completes a request it refuses,
/// so a refusal is only logged
fn process_request<A: MasterApplication>(
    core: &mut Core<A>,
    address: EndpointAddress,
    request: RequestMsg<A>,
) {
    use RequestMsg as R;
    let result = match request {
        R::Read(request, done) => core.read(address, request, done),
        R::ReadWith(request, reader, done) => core.read_with(address, request, reader, done),
        // a function code whose response isn't empty fails the request here, unsent, once the
        // queue admitted it, as the master would fail a request it can't encode
        R::ExpectEmptyResponse(function, request, done) => {
            match EmptyResponseFunction::try_from(function) {
                Ok(function) => core.expect_empty_response(address, function, request, done),
                Err(err) => {
                    done.complete(Err(err));
                    Ok(())
                }
            }
        }
        R::Operate(mode, headers, done) => core.operate(address, mode, headers, done),
        R::OperateNoAck(headers, done) => core.operate_no_ack(address, headers, done),
        R::ColdRestart(done) => core.cold_restart(address, done),
        R::WarmRestart(done) => core.warm_restart(address, done),
        R::SynchronizeTime(procedure, done) => core.synchronize_time(address, procedure, done),
        R::WriteDeadBands(headers, done) => core.write_dead_bands(address, headers, done),
        R::CheckLinkStatus(done) => core.check_link_status(address, done),
        R::GetFileAuthKey(credentials, done) => core.get_file_auth_key(address, credentials, done),
        R::OpenFile(request, done) => core.open_file(address, request, done),
        R::WriteFileBlock(handle, block, data, done) => {
            core.write_file_block(address, handle, block, data, done)
        }
        R::CloseFile(handle, done) => core.close_file(address, handle, done),
        R::GetFileInfo(path, done) => core.get_file_info(address, path, done),
        R::ReadFile(path, config, credentials, reader) => core.read_file(
            address,
            path,
            config,
            credentials,
            DropGuard::dismiss(reader),
        ),
        R::ReadDirectory(path, config, credentials, done) => {
            core.read_directory(address, path, config, credentials, done)
        }
    };
    if let Err(refused) = result {
        tracing::debug!("refused a request to {address}: {refused}");
    }
}

/// Process a poll message received `now`. A handle that demands or removes a poll is told only
/// that its message was queued, so a poll that no longer exists is only logged
fn process_poll_message<A: MasterApplication>(
    msg: PollMsg,
    core: &mut Core<A>,
    now: MonotonicTime,
) {
    match msg {
        PollMsg::Add(address, request, period, promise) => {
            promise.complete(core.add_poll(address, request, period, now))
        }
        PollMsg::Demand(id) => {
            // the demand was only queued, so a stale handle would otherwise do nothing unseen
            if let Err(err) = core.demand_poll(id, now) {
                tracing::warn!("{err}");
            }
        }
        PollMsg::Remove(id) => {
            if let Err(err) = core.remove_poll(id) {
                tracing::debug!("{err}");
            }
        }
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
    use crate::decode::{AppDecodeLevel, LinkDecodeLevel, TransportDecodeLevel};
    use crate::master::messages::Message;
    use crate::master::promise::Promise;
    use crate::master::tests::harness::link::{endpoint, request_segment, MASTER, OUTSTATION};
    use crate::master::tests::harness::requests::{
        class_0, class_0_request, disable_unsol_request,
    };
    use crate::master::{AssociationConfig, MasterChannel, MasterConfig, ReadRequest, TaskError};
    use crate::util::channel::request_queue;
    use crate::util::test_support::{
        link_frame, null, poll_once, quiet, segment_frame, transport_header, watchdog, NullHandler,
        WallClockBound, MASTER_REPLY, MASTER_REQUEST, OUTSTATION_REQUEST,
    };
    use dnp3_core::decode::DecodeLevel as CoreDecodeLevel;
    use dnp3_core::driver::MonotonicTime;

    const START: MonotonicTime = MonotonicTime::from_elapsed(Duration::ZERO);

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

    // catches a driver that, at a task boundary, also takes the handle messages queued while it
    // takes those already queued, so handles that keep sending could hold up the tasks forever,
    // or that takes only one of those already queued, leaving the rest behind the next task
    #[tokio::test]
    async fn a_task_boundary_takes_the_messages_queued_then_and_leaves_those_queued_meanwhile() {
        let _bound = WallClockBound::new();
        let (sender, messages) = request_queue(NonZeroUsize::new(3).unwrap());
        let mut control = TaskControl::<NullHandler> {
            messages,
            enabled: Enabled::Yes,
            physical: PhysDecodeLevel::Nothing,
        };
        let mut core = Core::stream(
            &MasterConfig::new(endpoint(MASTER)),
            StreamMasterSetup::new(),
            stream(),
            MonotonicTime::from_elapsed(Duration::ZERO),
        );
        let (answered, answers) = std::sync::mpsc::channel();
        // a request for the decode level, whose answer is recorded as `name`
        let request = |name: &'static str| {
            let answered = answered.clone();
            let promise = Promise::callback(move |_| answered.send(name).unwrap());
            Message::Master(MasterMsg::GetDecodeLevel(promise))
        };
        // the first answer queues a third request, as a handle's callback can
        let third = request("third");
        let queue = sender.clone();
        let first_answered = answered.clone();
        let first = Promise::callback(move |_| {
            first_answered.send("first").unwrap();
            queue.try_send_with(|| third).unwrap();
        });
        sender
            .try_send_with(|| Message::Master(MasterMsg::GetDecodeLevel(first)))
            .unwrap();
        sender.try_send_with(|| request("second")).unwrap();

        control
            .process_queued(&mut core, TokioClock::new())
            .await
            .unwrap();

        assert_eq!(answers.try_iter().collect::<Vec<_>>(), ["first", "second"]);
        assert_eq!(control.messages.queued(), 1);
    }

    // catches a decode level set while the master runs that the driver reports but doesn't pass
    // to the core, which would go on logging what it sends at the old level
    #[test]
    fn a_decode_level_set_while_running_reaches_the_core() {
        let (_sender, messages) = request_queue(NonZeroUsize::MIN);
        let mut control = TaskControl::<NullHandler> {
            messages,
            enabled: Enabled::Yes,
            physical: PhysDecodeLevel::Nothing,
        };
        let mut core = Core::stream(
            &MasterConfig::new(endpoint(MASTER)),
            StreamMasterSetup::new(),
            stream(),
            MonotonicTime::from_elapsed(Duration::ZERO),
        );
        let level = DecodeLevel::new(
            AppDecodeLevel::ObjectHeaders,
            TransportDecodeLevel::Header,
            LinkDecodeLevel::Payload,
            PhysDecodeLevel::Data,
        );

        let set = Message::Master(MasterMsg::SetDecodeLevel(level));
        control.process(set, &mut core, START).unwrap();

        assert_eq!(
            core.decode_level(),
            CoreDecodeLevel {
                application: AppDecodeLevel::ObjectHeaders,
                transport: TransportDecodeLevel::Header,
                link: LinkDecodeLevel::Payload,
            }
        );
    }
}
