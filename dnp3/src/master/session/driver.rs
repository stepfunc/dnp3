// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The Tokio loop of a master's sessions, and the handle messages it takes during and between them

use std::convert::Infallible;
use std::mem::DropGuard;
use std::ops::ControlFlow;

use dnp3_core::driver::{
    EndReason, Input, MonotonicTime, Now, Output, Read, Receive, ReceiveStep, Reply, Transmit,
};
use dnp3_core::master::{Complete, EmptyResponseFunction, Master};
use tokio::task::coop::consume_budget;

use crate::decode::{DecodeLevel, PhysDecodeLevel};
use crate::link::EndpointAddress;
use crate::master::messages::{MasterMsg, Message, RequestMsg};
use crate::master::poll::PollMsg;
use crate::master::promise::PromiseFamily;
use crate::master::MasterApplication;
use crate::phys::PhysLayer;
use crate::session::io::{read_into, reply_timed_out, write_frames, write_reply};
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// The core the driver runs, whose requesters wait on promises
pub(super) type Core<A> = Master<A, PromiseFamily>;

/// A session of the core the driver runs
pub(super) type Session<'a, A> = dnp3_core::master::Session<'a, A, PromiseFamily>;

/// What a master's sessions need besides the core: the clock, the handles' messages, whether
/// communication is enabled, and how physical I/O logs
pub(super) struct Driver<A: MasterApplication> {
    clock: TokioClock,
    messages: RequestReceiver<Message<A>>,
    enabled: Enabled,
    /// the level physical I/O logs at; the core keeps the levels of the other layers
    physical: PhysDecodeLevel,
}

impl<A: MasterApplication> Driver<A> {
    pub(super) fn new(
        clock: TokioClock,
        messages: RequestReceiver<Message<A>>,
        enabled: Enabled,
        physical: PhysDecodeLevel,
    ) -> Self {
        Self {
            clock,
            messages,
            enabled,
            physical,
        }
    }

    pub(super) fn enabled(&self) -> Enabled {
        self.enabled
    }

    /// True once shutdown is requested, or every handle is dropped
    pub(super) fn is_shutdown(&self) -> bool {
        self.messages.is_shutdown()
    }

    /// An observer of the shutdown signal, for waits outside the session
    pub(super) fn shutdown_listener(&self) -> ShutdownListener {
        self.messages.listener()
    }

    /// The time to pass the core's lifecycle and management calls
    pub(super) fn now_monotonic(&self) -> MonotonicTime {
        self.clock.now()
    }

    /// Receive and process the next handle message while there is no session, at the time it's
    /// received
    pub(super) async fn next_message(&mut self, master: &mut Core<A>) -> Result<(), StopReason> {
        let message = self.messages.receive().await?;
        self.process(message, Target::Offline(master), self.clock.now())
    }

    /// Run `session` until an error or a shutdown stops it, then end it: fail the task in progress
    /// with what stopped it, then the queued requests, and return it, unless a shutdown is pending
    /// once the task has failed (requested by a handle, or by the task's callbacks). Then fail the
    /// handles' queued requests before the associations', which fail with `Shutdown`, an order
    /// that holds when this future runs to completion, and return the shutdown, so the connection
    /// doesn't retry
    pub(super) async fn run(
        &mut self,
        io: &mut PhysLayer,
        mut session: Session<'_, A>,
    ) -> RunError {
        let Err(err) = self.run_until_stopped(io, &mut session).await;
        let now = self.clock.now();
        let ending = session.fail_active(err.into(), now);
        if !self.is_shutdown() {
            ending.end(err.into(), now);
            return err;
        }
        self.messages.drain().await;
        ending.end(EndReason::Shutdown, self.clock.now());
        RunError::Stop(StopReason::Shutdown)
    }

    /// Run `session` until an error or a shutdown, which it returns
    async fn run_until_stopped(
        &mut self,
        io: &mut PhysLayer,
        session: &mut Session<'_, A>,
    ) -> Result<Infallible, RunError> {
        loop {
            // a write or a wait sees a shutdown, but a task can end without either (a request
            // that can't be formatted), and tasks that keep doing so would never reach them
            self.check_shutdown()?;
            self.step(io, session).await?;
            // a step can complete without waiting, as when it takes a queued handle message, so
            // a queue that stays ready would keep other tasks on the worker from running
            consume_budget().await;
        }
    }

    /// Close the handles' queue and drop the messages in it, failing their requests
    pub(super) async fn close_and_drain(self) {
        self.messages.close_and_drain().await;
    }

    fn check_shutdown(&self) -> Result<(), RunError> {
        if self.is_shutdown() {
            return Err(RunError::Stop(StopReason::Shutdown));
        }
        Ok(())
    }

    /// The time to pass the core
    fn now(&self) -> Now {
        self.clock.read()
    }

    /// Poll `session` and do what it asks: write what it offers, take the handle messages already
    /// queued at a task boundary, or wait, and then act on what ended the wait
    async fn step(
        &mut self,
        io: &mut PhysLayer,
        session: &mut Session<'_, A>,
    ) -> Result<(), RunError> {
        let wake = match session.poll(self.now()) {
            Output::Transmit { tx, .. } => return self.transmit(io, tx).await,
            // tasks that keep ending without a write or a wait never reach the wait's handle
            // messages, so take the ones already queued here
            Output::Repoll { .. } => return Ok(self.process_queued(session).await?),
            Output::Wait {
                receive, deadline, ..
            } => self.wait(io, receive, deadline).await?,
        };
        match wake {
            Wake::Message(message) => {
                self.process(message, Target::Online(session), self.clock.now())?;
            }
            // the next poll runs what was due
            Wake::Deadline => {}
            // the time is read as the receive side hands the input over, before it's parsed and
            // logged, so the time a response arrived, which a time sync measures a round trip
            // with, doesn't include the time taken to parse it
            Wake::Input(input) => input.handle(self.now()).await,
        }
        Ok(())
    }

    /// Wait until a handle message, the deadline or input from the receive token `receive` ends
    /// the wait, and return which. A message already queued, a requested shutdown and a deadline
    /// already passed go before anything the receive side holds, such as the identifying header a
    /// connection starts with. The deadline check matters only if the clock moved since the poll
    async fn wait<'a>(
        &mut self,
        io: &mut PhysLayer,
        mut receive: Receive<'a, Core<A>>,
        deadline: Option<MonotonicTime>,
    ) -> Result<Wake<'a, A>, RunError> {
        if let Some(message) = self.messages.try_receive()? {
            return Ok(Wake::Message(message));
        }
        if self.clock.has_passed(deadline) {
            return Ok(Wake::Deadline);
        }
        loop {
            receive = match receive.step() {
                ReceiveStep::Reply { reply, .. } => self.reply(io, reply, deadline).await?,
                ReceiveStep::Read { read, .. } => match self.read(io, read, deadline).await? {
                    ControlFlow::Continue(receive) => receive,
                    ControlFlow::Break(wake) => return Ok(wake),
                },
                ReceiveStep::Input { input, .. } => return Ok(Wake::Input(input)),
                ReceiveStep::Close { fault, .. } => return Err(fault.into()),
            };
        }
    }

    /// Read into the space `read` lends, continuing with the receive token after the bytes read,
    /// unless a handle message, and with it a shutdown, or the deadline comes first and ends the
    /// wait. Biased, so a message wins over the deadline, and either over a read. A dropped read
    /// loses nothing: what was read stays in the core
    async fn read<'a>(
        &mut self,
        io: &mut PhysLayer,
        read: Read<'a, Core<A>>,
        deadline: Option<MonotonicTime>,
    ) -> Result<ControlFlow<Wake<'a, A>, Receive<'a, Core<A>>>, RunError> {
        tokio::select! {
            biased;
            res = self.messages.receive() => Ok(ControlFlow::Break(Wake::Message(res?))),
            _ = self.clock.sleep_until(deadline) => Ok(ControlFlow::Break(Wake::Deadline)),
            res = read_into(io, self.physical, read) => Ok(ControlFlow::Continue(res?)),
        }
    }

    /// Write the link-layer reply `reply` holds, returning the receive token it continues. A reply
    /// is finished before anything else: only a shutdown, or its wait's deadline, ends the write,
    /// and either ends the connection, so a write cut short is never followed by another. The
    /// write goes before the deadline, so a deadline that passed while reading doesn't end a
    /// connection whose reply completes at once
    async fn reply<'a>(
        &mut self,
        io: &mut PhysLayer,
        reply: Reply<'a, Core<A>>,
        deadline: Option<MonotonicTime>,
    ) -> Result<Receive<'a, Core<A>>, RunError> {
        tokio::select! {
            biased;
            _ = self.messages.wait_for_shutdown() => Err(StopReason::Shutdown.into()),
            res = write_reply(io, self.physical, reply) => Ok(res?),
            _ = self.clock.sleep_until(deadline) => Err(reply_timed_out()),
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
        let level = self.physical;
        let clock = self.clock;
        let write_result = tokio::select! {
            biased;
            _ = self.messages.wait_for_shutdown() => {
                return Err(RunError::Stop(StopReason::Shutdown));
            }
            res = write_frames(io, level, move || Now::new(clock.now(), None), tx) => res,
        };
        write_result?;
        Ok(())
    }

    /// Process the handle messages queued now without waiting, during `session`, each at the time
    /// it's received. Those queued meanwhile wait, so handles that keep sending can't hold up the
    /// tasks
    ///
    /// Each message spends the cooperative budget, so a long queue doesn't keep other tasks on
    /// the worker from running, such as one a completion it runs makes ready
    async fn process_queued(&mut self, session: &mut Session<'_, A>) -> Result<(), StopReason> {
        for _ in 0..self.messages.queued() {
            let Some(message) = self.messages.try_receive()? else {
                return Ok(());
            };
            self.process(message, Target::Online(session), self.clock.now())?;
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
        target: Target<'_, '_, A>,
        now: MonotonicTime,
    ) -> Result<(), StopReason> {
        match message {
            Message::Master(msg) => self.process_master_message(msg, target, now)?,
            Message::Request(address, request) => match target {
                Target::Online(session) => process_request(session, address, request),
                Target::Offline(master) => request.refuse(address, master.refusal(address)),
            },
            Message::Poll(msg) => process_poll_message(msg, target, now),
        }
        Ok(())
    }

    fn process_master_message(
        &mut self,
        msg: MasterMsg<A>,
        target: Target<'_, '_, A>,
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
                promise.complete(match target {
                    Target::Offline(master) => {
                        master.add_association(address, destination, config, *app, now)
                    }
                    Target::Online(session) => {
                        session.add_association(address, destination, config, *app, now)
                    }
                });
            }
            MasterMsg::RemoveAssociation(address) => {
                // the driver has no use for the application
                match target {
                    Target::Offline(master) => drop(master.remove_association(address)),
                    Target::Online(session) => drop(session.remove_association(address)),
                }
            }
            MasterMsg::SetDecodeLevel(level) => {
                self.physical = level.physical;
                match target {
                    Target::Offline(master) => master.set_decode_level(level.core()),
                    Target::Online(session) => session.set_decode_level(level.core()),
                }
            }
            MasterMsg::GetDecodeLevel(promise) => {
                let core = match target {
                    Target::Offline(master) => master.decode_level(),
                    Target::Online(session) => session.decode_level(),
                };
                promise.complete(Ok(DecodeLevel::from_parts(core, self.physical)));
            }
        }
        Ok(())
    }
}

/// Pass a request to the session's method for its kind. The session completes a request it
/// refuses, so a refusal is only logged
fn process_request<A: MasterApplication>(
    session: &mut Session<'_, A>,
    address: EndpointAddress,
    request: RequestMsg<A>,
) {
    use RequestMsg as R;
    let result = match request {
        R::Read(request, done) => session.read(address, request, done),
        R::ReadWith(request, reader, done) => session.read_with(address, request, reader, done),
        // a function code whose response isn't empty fails the request here, unsent, once the
        // queue admitted it, as the master would fail a request it can't encode
        R::ExpectEmptyResponse(function, request, done) => {
            match EmptyResponseFunction::try_from(function) {
                Ok(function) => session.expect_empty_response(address, function, request, done),
                Err(err) => {
                    done.complete(Err(err));
                    Ok(())
                }
            }
        }
        R::Operate(mode, headers, done) => session.operate(address, mode, headers, done),
        R::OperateNoAck(headers, done) => session.operate_no_ack(address, headers, done),
        R::ColdRestart(done) => session.cold_restart(address, done),
        R::WarmRestart(done) => session.warm_restart(address, done),
        R::SynchronizeTime(procedure, done) => session.synchronize_time(address, procedure, done),
        R::WriteDeadBands(headers, done) => session.write_dead_bands(address, headers, done),
        R::CheckLinkStatus(done) => session.check_link_status(address, done),
        R::GetFileAuthKey(credentials, done) => {
            session.get_file_auth_key(address, credentials, done)
        }
        R::OpenFile(request, done) => session.open_file(address, request, done),
        R::WriteFileBlock(handle, block, data, done) => {
            session.write_file_block(address, handle, block, data, done)
        }
        R::CloseFile(handle, done) => session.close_file(address, handle, done),
        R::GetFileInfo(path, done) => session.get_file_info(address, path, done),
        R::ReadFile(path, config, credentials, reader) => session.read_file(
            address,
            path,
            config,
            credentials,
            DropGuard::dismiss(reader),
        ),
        R::ReadDirectory(path, config, credentials, done) => {
            session.read_directory(address, path, config, credentials, done)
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
    target: Target<'_, '_, A>,
    now: MonotonicTime,
) {
    match msg {
        PollMsg::Add(address, request, period, promise) => promise.complete(match target {
            Target::Offline(master) => master.add_poll(address, request, period, now),
            Target::Online(session) => session.add_poll(address, request, period, now),
        }),
        PollMsg::Demand(id) => {
            let demanded = match target {
                Target::Offline(master) => master.demand_poll(id, now),
                Target::Online(session) => session.demand_poll(id, now),
            };
            // the demand was only queued, so a stale handle would otherwise do nothing unseen
            if let Err(err) = demanded {
                tracing::warn!("{err}");
            }
        }
        PollMsg::Remove(id) => {
            let removed = match target {
                Target::Offline(master) => master.remove_poll(id),
                Target::Online(session) => session.remove_poll(id),
            };
            if let Err(err) = removed {
                tracing::debug!("{err}");
            }
        }
    }
}

/// What ended a wait
enum Wake<'a, A: MasterApplication> {
    /// a handle's message, to process once the receive token no longer borrows the session
    Message(Message<A>),
    /// the deadline the session gave passed
    Deadline,
    /// the receive side has input for the session
    Input(Input<'a, Core<A>>),
}

/// What a handle message reaches: the master between sessions, or the session that runs it
enum Target<'a, 'b, A: MasterApplication> {
    Offline(&'b mut Core<A>),
    Online(&'b mut Session<'a, A>),
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::time::Duration;

    use dnp3_core::decode::DecodeLevel as CoreDecodeLevel;
    use dnp3_core::master::StreamMasterSetup;

    use super::*;
    use crate::decode::{AppDecodeLevel, LinkDecodeLevel, TransportDecodeLevel};
    use crate::link::LinkErrorMode;
    use crate::master::promise::Promise;
    use crate::master::tests::harness::link::{endpoint, MASTER};
    use crate::master::MasterConfig;
    use crate::util::channel::request_queue;
    use crate::util::test_support::{NullHandler, WallClockBound};

    const START: MonotonicTime = MonotonicTime::from_elapsed(Duration::ZERO);

    /// A master on a stream with no associations, built at the start of the clock
    fn core() -> Core<NullHandler> {
        let config = MasterConfig::new(endpoint(MASTER));
        Core::stream(
            &config,
            StreamMasterSetup::new(),
            LinkErrorMode::Close,
            START,
        )
    }

    /// A driver of a master that is enabled and logs no physical I/O, taking `messages`
    fn driver(messages: RequestReceiver<Message<NullHandler>>) -> Driver<NullHandler> {
        Driver::new(
            TokioClock::new(),
            messages,
            Enabled::Yes,
            PhysDecodeLevel::Nothing,
        )
    }

    // catches a driver that, at a task boundary, also takes the handle messages queued while it
    // takes those already queued, so handles that keep sending could hold up the tasks forever,
    // or that takes only one of those already queued, leaving the rest behind the next task
    #[tokio::test]
    async fn a_task_boundary_takes_the_messages_queued_then_and_leaves_those_queued_meanwhile() {
        let _bound = WallClockBound::new();
        let (sender, messages) = request_queue(NonZeroUsize::new(3).unwrap());
        let mut driver = driver(messages);
        let mut core = core();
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

        let mut session = core.begin_session(None, START);
        driver.process_queued(&mut session).await.unwrap();

        assert_eq!(answers.try_iter().collect::<Vec<_>>(), ["first", "second"]);
        assert_eq!(driver.messages.queued(), 1);
    }

    // catches a decode level set while the master runs that the driver reports but doesn't pass
    // to the core, which would go on logging what it sends at the old level
    #[test]
    fn a_decode_level_set_while_running_reaches_the_core() {
        let (_sender, messages) = request_queue(NonZeroUsize::MIN);
        let mut driver = driver(messages);
        let mut core = core();
        let mut session = core.begin_session(None, START);
        let level = DecodeLevel::new(
            AppDecodeLevel::ObjectHeaders,
            TransportDecodeLevel::Header,
            LinkDecodeLevel::Payload,
            PhysDecodeLevel::Data,
        );

        let set = Message::Master(MasterMsg::SetDecodeLevel(level));
        driver
            .process(set, Target::Online(&mut session), START)
            .unwrap();

        assert_eq!(
            session.decode_level(),
            CoreDecodeLevel {
                application: AppDecodeLevel::ObjectHeaders,
                transport: TransportDecodeLevel::Header,
                link: LinkDecodeLevel::Payload,
            }
        );
    }
}
