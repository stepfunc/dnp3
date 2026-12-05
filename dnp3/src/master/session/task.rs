// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::mem::DropGuard;

use tracing::Instrument;

use super::core::{MasterCore, Output, Transmit};
use crate::decode::{DecodeLevel, PhysDecodeLevel};
use crate::link::error::LinkFault;
use crate::link::{EndpointAddress, LinkConfig};
use crate::master::association::AssociationMap;
use crate::master::completion::Complete;
use crate::master::messages::{MasterMsg, Message, RequestMsg};
use crate::master::poll::PollMsg;
use crate::master::promise::PromiseFamily;
use crate::master::{MasterApplication, MasterChannelConfig};
use crate::phys::{PhysLayer, WriteProgress};
use crate::transport::{RealTransport, Transport, TransportReader};
use crate::util::channel::RequestReceiver;
use crate::util::clock::{MonotonicTime, Now, TokioClock};
use crate::util::end::EndReason;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// The core the driver runs, whose requesters wait on promises
type Core<A> = MasterCore<A, PromiseFamily>;

/// Thin Tokio driver wiring [`MasterCore`] and a [`Transport`] to a [`PhysLayer`] and the
/// handles' messages.
pub(crate) struct MasterTask<A: MasterApplication, T: Transport = RealTransport> {
    core: Core<A>,
    driver: Driver<A, T>,
}

impl<A: MasterApplication> MasterTask<A> {
    pub(crate) fn new(
        initial_state: Enabled,
        link_config: LinkConfig,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message<A>>,
    ) -> Self {
        let core = MasterCore::new(&config.master, AssociationMap::new());
        Self::with_transport(
            initial_state,
            TokioClock::new(),
            core,
            link_config,
            config,
            messages,
        )
    }

    pub(crate) fn seed_link(&mut self, seed_data: &[u8]) -> Result<(), LinkFault> {
        self.driver.reader.seed_link(seed_data)
    }
}

impl<A: MasterApplication, T: Transport> MasterTask<A, T> {
    /// A master running `core` on `clock`. The timers of the associations and polls added so far
    /// start now.
    pub(crate) fn with_transport(
        enabled: Enabled,
        clock: TokioClock,
        mut core: Core<A>,
        link_config: LinkConfig,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message<A>>,
    ) -> Self {
        let mut reader = crate::transport::create_transport_layer(
            link_config,
            crate::link::LinkRole::Master,
            config.master.master_address,
            config.master.rx_buffer_size.value(),
        );
        reader.set_parse_options(config.master.parse_options());
        core.set_decode_level(config.decode_level.into());
        core.start(Now::read(&clock));
        Self {
            core,
            driver: Driver {
                clock,
                reader,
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
    /// progress with it and reset the transport, and end the session unless it was shut down,
    /// which [`Self::finish`] does.
    ///
    /// Dropping this future drops the task in progress without notifying its association, so its
    /// requester sees what a dropped promise or file reader reports, and resets the transport as
    /// returning from it does.
    pub(crate) async fn run(&mut self, io: &mut PhysLayer) -> RunError {
        let mut task = std::mem::DropGuard::new(self, Self::abandon);
        let Self { core, driver } = &mut **task;
        driver.run(io, core).await
    }

    /// Drop the task in progress without reporting it, stop communicating, and reset the
    /// transport
    fn abandon(&mut self) {
        self.core.abandon();
        self.driver.reset();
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

/// Tokio I/O, clock, and handle control owned separately from [`MasterCore`] so transmit and wait
/// steps can run while borrows into the core or reader are live.
struct Driver<A: MasterApplication, T: Transport> {
    clock: TokioClock,
    reader: TransportReader<T>,
    control: TaskControl<A>,
}

impl<A: MasterApplication, T: Transport> Driver<A, T> {
    /// Run a session of the core until an error or shutdown, then end it with that
    async fn run(&mut self, io: &mut PhysLayer, core: &mut Core<A>) -> RunError {
        core.begin_session(self.now());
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
        core.span().in_scope(|| core.fail_active(err.into(), now));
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

    /// Poll the core, and write what it stages or wait, in the span of its task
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
            Output::Transmit(tx) => {
                let span = tx.span();
                self.transmit(io, progress, tx).instrument(span).await
            }
            Output::Wait(deadline) => {
                let span = core.span();
                self.wait(io, deadline, core).instrument(span).await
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
        // the frames of a transmission: they only continue what was formatted, and never reach the
        // scheduler. The core formatted and logged the first frame before this race, so a shutdown
        // requested from the task's start callback leaves TX logs of a frame never written
        let level = self.control.decode_level.physical;
        let write_result = tokio::select! {
            biased;
            _ = self.control.messages.wait_for_shutdown() => {
                return Err(RunError::Stop(StopReason::Shutdown));
            }
            res = write_frames(io, progress, level, self.clock, tx) => res,
        };
        write_result.map_err(EndReason::from)?;
        Ok(())
    }

    /// Wait for the next handle message, the deadline, or something read from the transport, and
    /// process what was read
    async fn wait(
        &mut self,
        io: &mut PhysLayer,
        deadline: Option<MonotonicTime>,
        core: &mut Core<A>,
    ) -> Result<(), RunError> {
        let level = self.control.decode_level;
        // biased, so a handle message, and with it a shutdown, wins over input or a deadline
        tokio::select! {
            biased;
            res = self.control.next_message(core, self.clock) => {
                res?;
                return Ok(());
            }
            _ = self.clock.sleep_until(deadline) => return Ok(()),
            res = self.reader.read(io, level) => res?,
        }
        if let Some(input) = self.reader.pop_response(level.application) {
            core.handle_input(input, Now::read(&self.clock)).await;
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.reader.reset();
    }
}

/// Write the bytes `tx` offers and those the core offers after them, telling the core each time
/// they're written, until the last bytes of the transmission are
///
/// `progress` records how much of the bytes being written the stream took, so a dropped call
/// followed by another resumes them where it stopped. The frames follow any link-layer reply a
/// dropped read left, which is finished first: no read runs between the frames of a
/// transmission, so none can queue another.
async fn write_frames<A: MasterApplication>(
    io: &mut PhysLayer,
    progress: &mut WriteProgress,
    level: PhysDecodeLevel,
    clock: TokioClock,
    mut tx: Transmit<'_, A, PromiseFamily>,
) -> Result<(), std::io::Error> {
    io.finish_reply().await?;
    loop {
        let chunk = tx.bytes();
        io.write_frame(chunk.bytes, chunk.destination, progress, level)
            .await?;
        // nothing runs between the write and the next poll, so they share one reading
        let now = Now::read(&clock);
        let Some(core) = tx.written(now) else {
            return Ok(());
        };
        // unreachable otherwise: `written` returns the core only after a frame that isn't the
        // last, and the transmission's next frame comes from the fragment already formatted
        let Output::Transmit(next) = core.poll(now) else {
            return Ok(());
        };
        tx = next;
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
    use crate::decode::{AppDecodeLevel, CoreDecodeLevel, LinkDecodeLevel, TransportDecodeLevel};
    use crate::link::EndpointAddress;
    use crate::master::association::AssociationConfig;
    use crate::master::messages::Message;
    use crate::master::promise::Promise;
    use crate::master::test_fixtures::{fragment_addr, null, NullHandler};
    use crate::master::MasterConfig;
    use crate::phys::PhysAddr;
    use crate::util::channel::request_queue;
    use crate::util::test_support::{poll_once, watchdog, MASTER_REPLY, MASTER_REQUEST};

    const START: Now = Now {
        monotonic: MonotonicTime::from_elapsed(Duration::ZERO),
        wall: None,
    };

    // catches a transmission written without first finishing the link-layer reply a dropped read
    // left, which would put the request in the middle of the reply
    #[tokio::test]
    async fn a_transmission_follows_the_reply_a_dropped_read_left() {
        watchdog(async {
            // the stream holds 4 bytes, so a dropped write leaves the reply partly written
            let (local, mut peer) = tokio::io::duplex(4);
            let mut io = PhysLayer::duplex(local);
            io.queue_reply(MASTER_REPLY, PhysAddr::NONE, PhysDecodeLevel::Nothing)
                .unwrap();
            assert!(poll_once(pin!(io.finish_reply())).is_pending());

            let outstation = EndpointAddress::raw(1024);
            let mut core = Core::new(
                &MasterConfig::new(EndpointAddress::raw(1)),
                AssociationMap::new(),
            );
            core.begin_session(START);
            core.add_association(
                fragment_addr(outstation),
                AssociationConfig::quiet(),
                null(),
                START,
            )
            .unwrap();
            let (promise, _rx) = Promise::one_shot();
            core.check_link_status(outstation, promise).unwrap();
            let Output::Transmit(tx) = core.poll(START) else {
                panic!("nothing to transmit");
            };

            let mut progress = WriteProgress::default();
            let level = PhysDecodeLevel::Nothing;
            // the stream closes once the transmission is written, so the peer reads to its end
            let write = async move {
                let mut io = io;
                write_frames(&mut io, &mut progress, level, TokioClock::new(), tx).await
            };
            let mut received = Vec::new();
            let (written, read) = tokio::join!(write, peer.read_to_end(&mut received));
            written.unwrap();
            read.unwrap();

            assert_eq!(received, [MASTER_REPLY, MASTER_REQUEST].concat());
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
        let mut core = Core::new(
            &MasterConfig::new(EndpointAddress::raw(1)),
            AssociationMap::new(),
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
