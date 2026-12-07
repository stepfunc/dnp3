// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The Tokio loop of a master's sessions, and the handle messages it takes during and between them

use std::convert::Infallible;
use std::mem::DropGuard;
use std::net::SocketAddr;

use dnp3_core::decode::DecodeLevel as CoreDecodeLevel;
use dnp3_core::driver::{EndReason, MonotonicTime, Now, Output, ReadStep, Transmit};
use dnp3_core::master::{Complete, EmptyResponseFunction, Master, PollId};
use tokio::task::coop::consume_budget;

use crate::app::Period;
use crate::decode::{DecodeLevel, PhysDecodeLevel};
use crate::link::EndpointAddress;
use crate::master::messages::{MasterMsg, Message, RequestMsg};
use crate::master::poll::PollMsg;
use crate::master::promise::{Promise, PromiseFamily};
use crate::master::{
    AssociationConfig, AssociationError, FileReader, MasterApplication, PollError, ReadRequest,
    TaskError,
};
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

    /// Run `session` until an error or a shutdown, which it returns
    pub(super) async fn communicate(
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

    /// End `session`, which stopped with `err`: fail the task in progress with it, then the queued
    /// requests, and return `err`, unless the task's callbacks requested shutdown. Then fail the
    /// handles' queued requests before the associations', which fail with `Shutdown`, and return
    /// the shutdown, so the connection doesn't retry
    pub(super) async fn end(&mut self, session: Session<'_, A>, err: RunError) -> RunError {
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

    /// Poll the session, and write what it offers, or run its read arm until the next handle
    /// message, the deadline, or input, and process what comes first
    async fn step(
        &mut self,
        io: &mut PhysLayer,
        session: &mut Session<'_, A>,
    ) -> Result<(), RunError> {
        let (mut read, deadline) = match session.poll(self.now()) {
            Output::Transmit { tx, .. } => return self.transmit(io, tx).await,
            Output::Wait { read, deadline, .. } => (read, deadline),
            // tasks that keep ending without a write or a wait never reach the wait's handle
            // messages, so take the ones already queued here
            Output::Repoll { .. } => return Ok(self.process_queued(session).await?),
        };
        // a message already queued, a requested shutdown, and a deadline already passed go
        // before anything the read arm holds, such as the identifying header a connection starts
        // with. The deadline check matters only if the clock moved since the poll
        if let Some(message) = self.messages.try_receive()? {
            return Ok(self.process(message, Target::Online(session), self.clock.now())?);
        }
        if self.clock.has_passed(deadline) {
            return Ok(());
        }
        let level = self.physical;
        loop {
            read = match read.step() {
                // a reply is finished before anything else: only a shutdown, or its wait's
                // deadline, ends it, and either ends the connection, so a write cut short is never
                // followed by another. The write goes before the deadline, so a deadline that
                // passed while reading doesn't end a connection whose reply completes at once
                ReadStep::Reply { reply, .. } => tokio::select! {
                    biased;
                    _ = self.messages.wait_for_shutdown() => {
                        return Err(RunError::Stop(StopReason::Shutdown));
                    }
                    res = write_reply(io, level, reply) => res?,
                    _ = self.clock.sleep_until(deadline) => return Err(reply_timed_out()),
                },
                // biased, so a handle message, and with it a shutdown, wins over input or a
                // deadline. A dropped read loses nothing: what was read stays in the core
                ReadStep::Read { read, .. } => tokio::select! {
                    biased;
                    res = self.messages.receive() => {
                        let message = res.map_err(StopReason::from)?;
                        let now = self.clock.now();
                        return Ok(self.process(message, Target::Online(session), now)?);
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
        mut target: Target<'_, '_, A>,
        now: MonotonicTime,
    ) -> Result<(), StopReason> {
        match message {
            Message::Master(msg) => self.process_master_message(msg, target, now)?,
            Message::Request(address, request) => process_request(&mut target, address, request),
            Message::Poll(msg) => process_poll_message(msg, &mut target, now),
        }
        Ok(())
    }

    fn process_master_message(
        &mut self,
        msg: MasterMsg<A>,
        mut target: Target<'_, '_, A>,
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
                promise.complete(target.add_association(address, destination, config, *app, now));
            }
            MasterMsg::RemoveAssociation(address) => {
                // the driver has no use for the application
                target.remove_association(address);
            }
            MasterMsg::SetDecodeLevel(level) => {
                self.physical = level.physical;
                target.set_decode_level(level.core());
            }
            MasterMsg::GetDecodeLevel(promise) => {
                promise.complete(Ok(DecodeLevel::from_parts(
                    target.decode_level(),
                    self.physical,
                )));
            }
        }
        Ok(())
    }
}

/// Pass a request to the session's method for its kind, or between sessions, complete it with the
/// master's refusal. Either completes a request it refuses, so a refusal is only logged
fn process_request<A: MasterApplication>(
    target: &mut Target<'_, '_, A>,
    address: EndpointAddress,
    request: RequestMsg<A>,
) {
    use RequestMsg as R;
    let result = match request {
        R::Read(request, done) => target.request(address, done, |session, done| {
            session.read(address, request, done)
        }),
        R::ReadWith(request, reader, done) => target.request(address, done, |session, done| {
            session.read_with(address, request, reader, done)
        }),
        // a function code whose response isn't empty fails the request here, unsent, before the
        // address is looked at, as the master would fail a request it can't encode
        R::ExpectEmptyResponse(function, request, done) => {
            match EmptyResponseFunction::try_from(function) {
                Ok(function) => target.request(address, done, |session, done| {
                    session.expect_empty_response(address, function, request, done)
                }),
                Err(err) => {
                    done.complete(Err(err));
                    Ok(())
                }
            }
        }
        R::Operate(mode, headers, done) => target.request(address, done, |session, done| {
            session.operate(address, mode, headers, done)
        }),
        R::OperateNoAck(headers, done) => target.request(address, done, |session, done| {
            session.operate_no_ack(address, headers, done)
        }),
        R::ColdRestart(done) => target.request(address, done, |session, done| {
            session.cold_restart(address, done)
        }),
        R::WarmRestart(done) => target.request(address, done, |session, done| {
            session.warm_restart(address, done)
        }),
        R::SynchronizeTime(procedure, done) => target.request(address, done, |session, done| {
            session.synchronize_time(address, procedure, done)
        }),
        R::WriteDeadBands(headers, done) => target.request(address, done, |session, done| {
            session.write_dead_bands(address, headers, done)
        }),
        R::CheckLinkStatus(done) => target.request(address, done, |session, done| {
            session.check_link_status(address, done)
        }),
        R::GetFileAuthKey(credentials, done) => target.request(address, done, |session, done| {
            session.get_file_auth_key(address, credentials, done)
        }),
        R::OpenFile(request, done) => target.request(address, done, |session, done| {
            session.open_file(address, request, done)
        }),
        R::WriteFileBlock(handle, block, data, done) => {
            target.request(address, done, |session, done| {
                session.write_file_block(address, handle, block, data, done)
            })
        }
        R::CloseFile(handle, done) => target.request(address, done, |session, done| {
            session.close_file(address, handle, done)
        }),
        R::GetFileInfo(path, done) => target.request(address, done, |session, done| {
            session.get_file_info(address, path, done)
        }),
        R::ReadFile(path, config, credentials, reader) => {
            // taken out of the message, the reader is told how the read ended once, here or by
            // the session, rather than that the master shut down
            let mut reader = DropGuard::dismiss(reader);
            match target {
                Target::Online(session) => {
                    session.read_file(address, path, config, credentials, reader)
                }
                Target::Offline(master) => {
                    let err = master.refusal(address);
                    reader.aborted(err.into());
                    Err(err)
                }
            }
        }
        R::ReadDirectory(path, config, credentials, done) => {
            target.request(address, done, |session, done| {
                session.read_directory(address, path, config, credentials, done)
            })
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
    target: &mut Target<'_, '_, A>,
    now: MonotonicTime,
) {
    match msg {
        PollMsg::Add(address, request, period, promise) => {
            promise.complete(target.add_poll(address, request, period, now))
        }
        PollMsg::Demand(id) => {
            // the demand was only queued, so a stale handle would otherwise do nothing unseen
            if let Err(err) = target.demand_poll(id, now) {
                tracing::warn!("{err}");
            }
        }
        PollMsg::Remove(id) => {
            if let Err(err) = target.remove_poll(id) {
                tracing::debug!("{err}");
            }
        }
    }
}

/// What a handle message reaches: the master between sessions, or the session that runs it
enum Target<'a, 'b, A: MasterApplication> {
    Offline(&'b mut Core<A>),
    Online(&'b mut Session<'a, A>),
}

impl<'a, A: MasterApplication> Target<'a, '_, A> {
    /// Make a request with `submit` during a session. Between sessions, complete `done` with the
    /// master's refusal, which is returned
    fn request<T, E, F>(
        &mut self,
        address: EndpointAddress,
        done: Promise<Result<T, E>>,
        submit: F,
    ) -> Result<(), TaskError>
    where
        E: From<TaskError>,
        F: FnOnce(&mut Session<'a, A>, Promise<Result<T, E>>) -> Result<(), TaskError>,
    {
        match self {
            Self::Online(session) => submit(session, done),
            Self::Offline(master) => {
                let err = master.refusal(address);
                done.complete(Err(err.into()));
                Err(err)
            }
        }
    }

    fn add_association(
        &mut self,
        address: EndpointAddress,
        destination: Option<SocketAddr>,
        config: AssociationConfig,
        app: A,
        now: MonotonicTime,
    ) -> Result<(), AssociationError> {
        match self {
            Self::Offline(master) => master.add_association(address, destination, config, app, now),
            Self::Online(session) => {
                session.add_association(address, destination, config, app, now)
            }
        }
    }

    fn remove_association(&mut self, address: EndpointAddress) -> Option<A> {
        match self {
            Self::Offline(master) => master.remove_association(address),
            Self::Online(session) => session.remove_association(address),
        }
    }

    fn add_poll(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        period: Period,
        now: MonotonicTime,
    ) -> Result<PollId, PollError> {
        match self {
            Self::Offline(master) => master.add_poll(address, request, period, now),
            Self::Online(session) => session.add_poll(address, request, period, now),
        }
    }

    fn demand_poll(&mut self, id: PollId, now: MonotonicTime) -> Result<(), PollError> {
        match self {
            Self::Offline(master) => master.demand_poll(id, now),
            Self::Online(session) => session.demand_poll(id, now),
        }
    }

    fn remove_poll(&mut self, id: PollId) -> Result<(), PollError> {
        match self {
            Self::Offline(master) => master.remove_poll(id),
            Self::Online(session) => session.remove_poll(id),
        }
    }

    fn set_decode_level(&mut self, level: CoreDecodeLevel) {
        match self {
            Self::Offline(master) => master.set_decode_level(level),
            Self::Online(session) => session.set_decode_level(level),
        }
    }

    fn decode_level(&self) -> CoreDecodeLevel {
        match self {
            Self::Offline(master) => master.decode_level(),
            Self::Online(session) => session.decode_level(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::time::Duration;

    use dnp3_core::master::StreamMasterSetup;

    use super::*;
    use crate::decode::{AppDecodeLevel, LinkDecodeLevel, TransportDecodeLevel};
    use crate::link::LinkErrorMode;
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
