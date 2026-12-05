// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::mem::DropGuard;

use super::core::{Input, MasterCore, Output, Transmit, Wait};
use crate::decode::DecodeLevel;
use crate::link::constant::LINK_HEADER_LENGTH;
use crate::link::EndpointAddress;
use crate::master::association::AssociationMap;
use crate::master::completion::Complete;
use crate::master::messages::{MasterMsg, Message, RequestMsg};
use crate::master::poll::PollMsg;
use crate::master::promise::PromiseFamily;
use crate::master::{MasterApplication, MasterChannelConfig};
use crate::phys::{PhysLayer, WriteProgress};
use crate::session::io::{read_arm, write_frames};
use crate::transport::real::reader::ReceiveConfig;
use crate::util::channel::RequestReceiver;
use crate::util::clock::{MonotonicTime, Now, TokioClock};
use crate::util::end::EndReason;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// The core the driver runs, whose requesters wait on promises
type Core<A> = MasterCore<A, PromiseFamily>;

/// Thin Tokio driver wiring [`MasterCore`] to a [`PhysLayer`] and the handles' messages.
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
        let core = MasterCore::new(&config.master, receive, AssociationMap::new());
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
        core.start(Now::read(&clock));
        Self {
            core,
            driver: Driver {
                clock,
                control: TaskControl {
                    messages,
                    enabled,
                    decode_level: config.decode_level,
                },
            },
        }
    }

    pub(crate) fn enabled(&self) -> Enabled {
        self.driver.control.enabled
    }

    /// Run a session of the master until an error or shutdown occurs, then fail the task in
    /// progress with it, and end the session unless it was shut down, which [`Self::finish`]
    /// does. A connection identified by the link `header` it received first starts with it.
    ///
    /// Dropping this future drops the task in progress without notifying its association, so its
    /// requester sees what a dropped promise or file reader reports.
    pub(crate) async fn run(
        &mut self,
        io: &mut PhysLayer,
        header: Option<[u8; LINK_HEADER_LENGTH]>,
    ) -> RunError {
        let mut task = DropGuard::new(self, Self::abandon);
        let Self { core, driver } = &mut **task;
        driver.run(io, core, header).await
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
        core.end_session(EndReason::Shutdown, Now::read(&driver.clock));
    }
}

/// Tokio clock and handle control owned separately from [`MasterCore`] so transmit and wait steps
/// can run while borrows into the core are live.
struct Driver<A: MasterApplication> {
    clock: TokioClock,
    control: TaskControl<A>,
}

/// What won the race of a [`Wait`]
enum Event<A: MasterApplication, I> {
    /// a handle message, which is processed once the read arm is dropped
    Message(Message<A>),
    /// input from the read arm
    Input(I),
}

impl<A: MasterApplication> Driver<A> {
    /// Run a session of the core, which starts with `header` if there is one, until an error or
    /// shutdown, then end it with that
    async fn run(
        &mut self,
        io: &mut PhysLayer,
        core: &mut Core<A>,
        header: Option<[u8; LINK_HEADER_LENGTH]>,
    ) -> RunError {
        core.begin_session(self.now(), header.as_ref());
        // how much of the bytes being written this connection has taken
        let mut progress = WriteProgress::default();
        loop {
            // a write or a wait sees a shutdown, but a task can end without either (a request
            // that can't be formatted), and tasks that keep doing so would never reach them
            if let Err(err) = self.check_shutdown() {
                return self.end(core, err);
            }
            if let Err(err) = self.step(io, &mut progress, core).await {
                return self.end(core, err);
            }
        }
    }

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
        Now::read(&self.clock)
    }

    /// Poll the core, and write what it offers, or wait and process what wins the wait
    ///
    /// `progress` is how much of the bytes the connection has taken, kept from one step to the
    /// next.
    async fn step(
        &mut self,
        io: &mut PhysLayer,
        progress: &mut WriteProgress,
        core: &mut Core<A>,
    ) -> Result<(), RunError> {
        match core.poll(self.now()) {
            Output::Transmit(tx) => self.transmit(io, progress, tx).await,
            Output::Wait { read, deadline } => {
                match self.wait(io, progress, read, deadline).await? {
                    None => {}
                    Some(Event::Message(message)) => {
                        self.control.process(message, core, self.now())?
                    }
                    // the time is read as the read arm hands the input over, before it's parsed
                    // and logged, so the time a response arrived, which a time sync measures a
                    // round trip with, doesn't include the time taken to parse it
                    Some(Event::Input(input)) => input.handle(self.now()).await,
                }
                Ok(())
            }
            // tasks that keep ending without a write or a wait never reach the wait's handle
            // messages, so take the ones already queued here
            Output::Repoll => Ok(self.control.process_queued(core, self.clock)?),
        }
    }

    /// Write the transmission whose first bytes `tx` offers, starting where `progress` says
    async fn transmit(
        &mut self,
        io: &mut PhysLayer,
        progress: &mut WriteProgress,
        tx: Transmit<'_, A, PromiseFamily>,
    ) -> Result<(), RunError> {
        // a write can block on a peer that stops reading. Unlike the outstation's, it can't process
        // other handle messages: the transmission borrows the core, and with it the associations
        // they update. Biased, so a shutdown already requested writes nothing. One race covers all
        // the bytes of a transmission, a link-layer reply that goes ahead of it included: they
        // only continue what was formatted, and never reach the scheduler. The core formatted and
        // logged the first frame before this race, so a shutdown requested from the task's start
        // callback leaves TX logs of a frame never written
        let level = self.control.decode_level.physical;
        let clock = self.clock;
        let write_result = tokio::select! {
            biased;
            _ = self.control.messages.wait_for_shutdown() => {
                return Err(RunError::Stop(StopReason::Shutdown));
            }
            res = write_frames(io, progress, level, move || Now::read(&clock), tx) => res,
        };
        write_result.map_err(EndReason::from)?;
        Ok(())
    }

    /// Wait for the next handle message, the deadline, or input from the read arm `read`
    async fn wait<'a>(
        &mut self,
        io: &mut PhysLayer,
        progress: &mut WriteProgress,
        read: Wait<'a, A, PromiseFamily>,
        deadline: Option<MonotonicTime>,
    ) -> Result<Option<Event<A, Input<'a, A, PromiseFamily>>>, RunError> {
        let level = self.control.decode_level.physical;
        // biased, so a handle message, and with it a shutdown, wins over input or a deadline. The
        // read arm is raced as a whole, so a stalled link-layer reply doesn't hold them up
        let event = tokio::select! {
            biased;
            res = self.control.messages.receive() => Event::Message(res.map_err(StopReason::from)?),
            _ = self.clock.sleep_until(deadline) => return Ok(None),
            res = read_arm(io, progress, level, read) => Event::Input(res?),
        };
        Ok(Some(event))
    }
}

/// Handle-driven control state kept separate from I/O so `tokio::select!` can borrow it alongside
/// reads and writes.
struct TaskControl<A: MasterApplication> {
    messages: RequestReceiver<Message<A>>,
    enabled: Enabled,
    decode_level: DecodeLevel,
}

impl<A: MasterApplication> TaskControl<A> {
    /// Receive and process the next handle message, at the time it's received on `clock`
    async fn next_message(
        &mut self,
        core: &mut Core<A>,
        clock: TokioClock,
    ) -> Result<(), StopReason> {
        let message = self.messages.receive().await?;
        self.process(message, core, Now::read(&clock))
    }

    /// Process the handle messages queued now without waiting, during a session, each at the time
    /// it's received on `clock`. Those queued meanwhile wait, so handles that keep sending can't
    /// hold up the tasks
    fn process_queued(&mut self, core: &mut Core<A>, clock: TokioClock) -> Result<(), StopReason> {
        for _ in 0..self.messages.queued() {
            let Some(message) = self.messages.try_receive() else {
                return Ok(());
            };
            self.process(message, core, Now::read(&clock))?;
        }
        Ok(())
    }

    /// Process a handle message received `now`. During a session, a master message that leaves
    /// communication disabled stops it
    fn process(
        &mut self,
        message: Message<A>,
        core: &mut Core<A>,
        now: Now,
    ) -> Result<(), StopReason> {
        match message {
            Message::Master(msg) => {
                self.process_master_message(msg, core, now);
                if core.is_online() && self.enabled != Enabled::Yes {
                    return Err(StopReason::Disable);
                }
            }
            Message::Request(address, request) => process_request(core, address, request),
            Message::Poll(msg) => process_poll_message(msg, core, now),
        }
        Ok(())
    }

    fn process_master_message(&mut self, msg: MasterMsg<A>, core: &mut Core<A>, now: Now) {
        match msg {
            MasterMsg::EnableCommunication(enabled) => {
                match enabled {
                    Enabled::Yes => tracing::info!("communication enabled"),
                    Enabled::No => tracing::info!("communication disabled"),
                }
                self.enabled = enabled;
            }
            MasterMsg::AddAssociation(address, config, app, promise) => {
                promise.complete(
                    core.add_association(address, config, *app, now)
                        .map(|_| ())
                        .map_err(Into::into),
                );
            }
            MasterMsg::RemoveAssociation(address) => {
                // the driver has no use for the application
                core.remove_association(address);
            }
            MasterMsg::SetDecodeLevel(level) => {
                self.decode_level = level;
                core.set_decode_level(level.into());
            }
            MasterMsg::GetDecodeLevel(promise) => {
                promise.complete(Ok(self.decode_level));
            }
        }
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
        PollMsg::Add(address, request, period, promise) => promise.complete(
            core.add_poll(address, request, period, now)
                .map_err(Into::into),
        ),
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
    use std::time::Duration;

    use tokio::io::AsyncReadExt;

    use super::*;
    use crate::decode::{
        AppDecodeLevel, CoreDecodeLevel, LinkDecodeLevel, PhysDecodeLevel, TransportDecodeLevel,
    };
    use crate::link::{EndpointAddress, LinkConfig, LinkRole};
    use crate::master::association::AssociationConfig;
    use crate::master::messages::Message;
    use crate::master::promise::Promise;
    use crate::master::session::core::ReadStep;
    use crate::master::test_fixtures::{fragment_addr, null, NullHandler};
    use crate::master::tests::harness::requests::disable_unsol_request;
    use crate::master::MasterConfig;
    use crate::phys::PhysAddr;
    use crate::transport::real::sequence::Sequence as TransportSequence;
    use crate::transport::real::writer::fragment_frames;
    use crate::util::channel::request_queue;
    use crate::util::test_support::{
        poll_once, watchdog, MASTER_REPLY, MASTER_REQUEST, OUTSTATION_REQUEST,
    };

    const MASTER: EndpointAddress = EndpointAddress::raw(1);
    const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);

    const START: Now = Now {
        monotonic: MonotonicTime::from_elapsed(Duration::ZERO),
        wall: None,
    };

    fn stream() -> ReceiveConfig {
        ReceiveConfig::stream(LinkConfig::test())
    }

    // catches a transmission written without first finishing the link-layer reply a dropped read
    // arm left, which would put the request in the middle of the reply, or without it
    #[tokio::test]
    async fn a_transmission_follows_the_reply_a_dropped_read_arm_left() {
        watchdog(async {
            // the stream holds 4 bytes, so a dropped write leaves the reply partly written
            let (local, mut peer) = tokio::io::duplex(4);
            let mut io = PhysLayer::duplex(local);
            let mut progress = WriteProgress::default();
            let level = PhysDecodeLevel::Nothing;

            let mut core = Core::new(&MasterConfig::new(MASTER), stream(), AssociationMap::new());
            core.begin_session(START, None);
            core.add_association(
                fragment_addr(OUTSTATION),
                AssociationConfig::quiet(),
                null(),
                START,
            )
            .unwrap();
            {
                let Output::Wait { read, .. } = core.poll(START) else {
                    panic!("nothing to read");
                };
                let ReadStep::Read(mut space) = read.step() else {
                    panic!("expected a read");
                };
                for (dest, src) in space.space().iter_mut().zip(OUTSTATION_REQUEST) {
                    *dest = src;
                }
                let ReadStep::Reply(reply) = space.received(10, PhysAddr::NONE).step() else {
                    panic!("expected the reply");
                };
                let chunk = reply.chunk();
                let write = io.write_frame(chunk.bytes, chunk.destination, &mut progress, level);
                assert!(poll_once(pin!(write)).is_pending());
            }

            let (promise, _rx) = Promise::one_shot();
            core.check_link_status(OUTSTATION, promise).unwrap();
            let Output::Transmit(tx) = core.poll(START) else {
                panic!("nothing to transmit");
            };
            // the stream closes once the transmission is written, so the peer reads to its end
            let write = async move {
                let mut io = io;
                write_frames(&mut io, &mut progress, level, || START, tx).await
            };
            let mut received = Vec::new();
            let (written, read) = tokio::join!(write, peer.read_to_end(&mut received));
            written.unwrap();
            read.unwrap();

            assert_eq!(received, [MASTER_REPLY, MASTER_REQUEST].concat());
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
                fragment_addr(OUTSTATION),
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
                err = task.run(&mut io, Some(OUTSTATION_REQUEST)) => panic!("the run ended: {err:?}"),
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

    // catches a decode level set while the master runs that the driver reports but doesn't pass
    // to the core, which would go on logging what it sends at the old level
    #[test]
    fn a_decode_level_set_while_running_reaches_the_core() {
        let (_sender, messages) = request_queue(NonZeroUsize::MIN);
        let mut control = TaskControl::<NullHandler> {
            messages,
            enabled: Enabled::Yes,
            decode_level: DecodeLevel::nothing(),
        };
        let mut core = Core::new(&MasterConfig::new(MASTER), stream(), AssociationMap::new());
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
