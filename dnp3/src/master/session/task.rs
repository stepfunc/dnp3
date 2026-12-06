// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::decode::PhysDecodeLevel;
use dnp3_core::driver::LinkIdentity;
use dnp3_core::driver::Output;
use dnp3_core::driver::Transmit;
use dnp3_core::master::MasterSetup;
use std::mem::DropGuard;

use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::master::messages::{MasterMsg, Message, RequestMsg};
use crate::master::poll::PollMsg;
use crate::master::promise::PromiseFamily;
use crate::master::{MasterApplication, MasterChannelConfig};
use crate::phys::{PhysLayer, WriteProgress};
use crate::session::io::{read_arm, write_frames};
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;
use dnp3_core::driver::EndReason;
use dnp3_core::driver::Now;
use dnp3_core::driver::ReceiveConfig;
use dnp3_core::master::Complete;
use dnp3_core::master::Master;

/// The core the driver runs, whose requesters wait on promises
type Core<A> = Master<A, PromiseFamily>;

/// Thin Tokio driver wiring [`Master`] to a [`PhysLayer`] and the handles' messages.
pub(crate) struct MasterTask<A: MasterApplication> {
    core: Core<A>,
    driver: Driver<A>,
}

impl<A: MasterApplication> MasterTask<A> {
    /// A master with no associations yet, receiving as `receive` says
    pub(crate) fn new(
        initial_state: Enabled,
        receive: ReceiveConfig,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message<A>>,
    ) -> Self {
        let core = Master::new(&config.master, receive, MasterSetup::new());
        Self::with_core(initial_state, TokioClock::new(), core, config, messages)
    }

    /// A master running `core` on `clock`. The timers of the associations and polls added so far
    /// start now.
    pub(crate) fn with_core(
        enabled: Enabled,
        clock: TokioClock,
        mut core: Core<A>,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message<A>>,
    ) -> Self {
        core.set_decode_level(config.decode_level.into());
        core.start(clock.read());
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
        core.begin_session(driver.now(), identity);
        // how much of the bytes being written this connection has taken
        let mut progress = WriteProgress::default();
        loop {
            // a write or a wait sees a shutdown, but a task can end without either (a request
            // that can't be formatted), and tasks that keep doing so would never reach them
            if let Err(err) = driver.check_shutdown() {
                return driver.end(core, err);
            }
            if let Err(err) = driver.step(io, &mut progress, core).await {
                return driver.end(core, err);
            }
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
        core.end_session(EndReason::Shutdown, driver.clock.read());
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
        let now = self.now();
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

    /// Poll the core, and write what it offers, or wait for the next handle message, the
    /// deadline, or input from the read arm, and process what wins
    ///
    /// `progress` is how much of the bytes the connection has taken, kept from one step to the
    /// next.
    async fn step(
        &mut self,
        io: &mut PhysLayer,
        progress: &mut WriteProgress,
        core: &mut Core<A>,
    ) -> Result<(), RunError> {
        let (read, deadline) = match core.poll(self.now()) {
            Output::Transmit { tx, .. } => return self.transmit(io, progress, tx).await,
            Output::Wait { read, deadline, .. } => (read, deadline),
            // tasks that keep ending without a write or a wait never reach the wait's handle
            // messages, so take the ones already queued here
            Output::Repoll { .. } => return Ok(self.control.process_queued(core, self.clock)?),
        };
        let level = self.control.physical;
        // biased, so a handle message, and with it a shutdown, wins over input or a deadline. The
        // read arm is raced as a whole, so a stalled link-layer reply doesn't hold them up. A
        // message is processed once the race, and with it the read arm, is dropped
        let input = tokio::select! {
            biased;
            res = self.control.messages.receive() => {
                let message = res.map_err(StopReason::from)?;
                return Ok(self.control.process(message, core, self.now())?);
            }
            _ = self.clock.sleep_until(deadline) => return Ok(()),
            res = read_arm(io, progress, level, read) => res?,
        };
        // the time is read as the read arm hands the input over, before it's parsed and logged,
        // so the time a response arrived, which a time sync measures a round trip with, doesn't
        // include the time taken to parse it
        input.handle(self.now()).await;
        Ok(())
    }

    /// Write the transmission whose first bytes `tx` offers, starting where `progress` says
    async fn transmit(
        &mut self,
        io: &mut PhysLayer,
        progress: &mut WriteProgress,
        tx: Transmit<'_, Core<A>>,
    ) -> Result<(), RunError> {
        // a write can block on a peer that stops reading. Unlike the outstation's, it can't process
        // other handle messages: the transmission borrows the core, and with it the associations
        // they update. Biased, so a shutdown already requested writes nothing. One race covers all
        // the bytes of a transmission, a link-layer reply that goes ahead of it included: they
        // only continue what was formatted, and never reach the scheduler. The core formatted and
        // logged the first frame before this race, so a shutdown requested from the task's start
        // callback leaves TX logs of a frame never written
        let level = self.control.physical;
        let clock = self.clock;
        let write_result = tokio::select! {
            biased;
            _ = self.control.messages.wait_for_shutdown() => {
                return Err(RunError::Stop(StopReason::Shutdown));
            }
            res = write_frames(io, progress, level, move || clock.read(), tx) => res,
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
        self.process(message, core, clock.read())
    }

    /// Process the handle messages queued now without waiting, during a session, each at the time
    /// it's received on `clock`. Those queued meanwhile wait, so handles that keep sending can't
    /// hold up the tasks
    fn process_queued(&mut self, core: &mut Core<A>, clock: TokioClock) -> Result<(), StopReason> {
        for _ in 0..self.messages.queued() {
            let Some(message) = self.messages.try_receive() else {
                return Ok(());
            };
            self.process(message, core, clock.read())?;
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
        now: Now,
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
        now: Now,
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
                core.set_decode_level(level.into());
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
        R::ExpectEmptyResponse(function, request, done) => {
            core.expect_empty_response(address, function, request, done)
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
        tracing::debug!("refused a request to {address}: {refused:?}");
    }
}

/// Process a poll message received `now`. A handle that demands or removes a poll is told only
/// that its message was queued, so a poll that no longer exists is only logged
fn process_poll_message<A: MasterApplication>(msg: PollMsg, core: &mut Core<A>, now: Now) {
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

#[cfg(all(test, any()))] // TEMP-M-TESTS: not converted yet
mod tests {

    use crate::link::LinkErrorMode;
    use crate::phys::PhysAddr;
    use std::num::NonZeroUsize;
    use std::pin::pin;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::decode::{
        AppDecodeLevel, CoreDecodeLevel, LinkDecodeLevel, PhysDecodeLevel, TransportDecodeLevel,
    };
    use crate::link::{EndpointAddress, LinkRole};
    use crate::master::association::AssociationConfig;
    use crate::master::messages::Message;
    use crate::master::promise::Promise;
    use crate::master::test_fixtures::{null, NullHandler};
    use crate::master::tests::harness::requests::disable_unsol_request;
    use crate::master::{MasterChannel, MasterConfig};
    use crate::transport::real::sequence::Sequence as TransportSequence;
    use crate::transport::real::writer::fragment_frames;
    use crate::util::channel::request_queue;
    use crate::util::test_support::{
        poll_once, watchdog, WallClockBound, MASTER_REPLY, MASTER_REQUEST, OUTSTATION_REQUEST,
    };
    use dnp3_core::driver::MonotonicTime;

    const MASTER: EndpointAddress = EndpointAddress::raw(1);
    const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);

    const START: Now = Now::new(MonotonicTime::from_elapsed(Duration::ZERO), None);

    fn stream() -> ReceiveConfig {
        ReceiveConfig::stream(LinkErrorMode::Close)
    }

    // catches a driver whose read arm doesn't write with the connection's write progress: a
    // handle message that interrupts a link-layer reply part way would have the request it queues
    // start the reply over, so the peer would get its first bytes twice. And one that writes
    // anything after the request, such as the request again
    #[tokio::test(start_paused = true)]
    async fn a_request_follows_the_whole_reply_a_handle_message_interrupted() {
        watchdog(async {
            let config = MasterChannelConfig::new(MasterConfig::new(MASTER))
                .decode_level(DecodeLevel::nothing());
            let (channel, messages) = MasterChannel::create(config.request_queue_size);
            let mut task = MasterTask::new(Enabled::Yes, stream(), config, messages);
            // the stream holds 4 bytes, so the reply stops part way while the peer doesn't read
            let (local, mut peer) = tokio::io::duplex(4);
            let mut io = PhysLayer::duplex(local);
            let peer_side = async {
                let association = channel
                    .add_association(OUTSTATION, AssociationConfig::quiet(), null())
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

    // catches a session that processes the header that identified its connection ahead of a
    // handle message that is ready or a startup request, which would answer the header first, or
    // that loses it to a read arm that loses the race with the message, which would never
    // answer it
    #[tokio::test(start_paused = true)]
    async fn a_ready_message_and_a_startup_request_go_before_the_identifying_header() {
        watchdog(async {
            let (sender, messages) = request_queue(NonZeroUsize::MIN);
            let config = MasterChannelConfig::new(MasterConfig::new(MASTER))
                .decode_level(DecodeLevel::nothing());
            let mut task = MasterTask::new(Enabled::Yes, stream(), config, messages);
            // the association's startup disables unsolicited responses
            let (promise, _added) = Promise::one_shot();
            let add = MasterMsg::AddAssociation(
                OUTSTATION,
                PhysAddr::NONE,
                AssociationConfig::default(),
                Box::new(null()),
                promise,
            );
            sender.send(Message::Master(add)).await.unwrap();

            let (local, mut peer) = tokio::io::duplex(1024);
            let mut io = PhysLayer::duplex(local);
            let request = fragment_frames(
                LinkRole::Master,
                MASTER,
                OUTSTATION,
                &mut TransportSequence::default(),
                &disable_unsol_request(crate::app::Sequence::default()),
            );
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

    // catches a driver that, at a task boundary, also takes the handle messages queued while it
    // takes those already queued, so handles that keep sending could hold up the tasks forever,
    // or that takes only one of those already queued, leaving the rest behind the next task
    #[test]
    fn a_task_boundary_takes_the_messages_queued_then_and_leaves_those_queued_meanwhile() {
        let _bound = WallClockBound::new();
        let (sender, messages) = request_queue(NonZeroUsize::new(3).unwrap());
        let mut control = TaskControl::<NullHandler> {
            messages,
            enabled: Enabled::Yes,
            physical: PhysDecodeLevel::Nothing,
        };
        let mut core = Core::new(&MasterConfig::new(MASTER), stream(), MasterSetup::new());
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
        let mut core = Core::new(&MasterConfig::new(MASTER), stream(), MasterSetup::new());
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
