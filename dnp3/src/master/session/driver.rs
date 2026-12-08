// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The Tokio loop of a master's sessions, and the handle messages it takes during and between them

use std::mem::DropGuard;

use dnp3_core::driver::{Action, MonotonicTime, Now, Read, Transmit};
use dnp3_core::master::{Complete, EmptyResponseFunction, Management, Master};
use tokio::task::coop::consume_budget;

use crate::decode::{DecodeLevel, PhysDecodeLevel};
use crate::link::EndpointAddress;
use crate::master::messages::{MasterMsg, Message, RequestMsg};
use crate::master::poll::PollMsg;
use crate::master::promise::PromiseFamily;
use crate::master::MasterApplication;
use crate::phys::PhysLayer;
use crate::session::io::{read_into, write_frames, write_timed_out};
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

    /// Receive and process the next handle message while there is no session, at the time it's
    /// received
    pub(super) async fn next_message(&mut self, master: &mut Core<A>) -> Result<(), StopReason> {
        let message = self.messages.receive().await?;
        self.process(message, Target::Offline(master))
    }

    /// Run `session` until an error or a shutdown stops it, then end it: fail the task in progress
    /// with what stopped it, then the queued requests. Returns what stopped it, or a shutdown if
    /// one is pending once the session has ended, as when the failed task's callbacks requested
    /// it, so the connection doesn't retry. [`Self::close_and_drain`] fails the handles' requests
    pub(super) async fn run(
        &mut self,
        io: &mut PhysLayer,
        mut session: Session<'_, A>,
    ) -> RunError {
        let Err(err) = self.run_until_stopped(io, &mut session).await;
        session.end(err.into());
        if self.is_shutdown() {
            return RunError::Stop(StopReason::Shutdown);
        }
        err
    }

    /// Run `session` until an error or a shutdown, which it returns. The loop keeps nothing from
    /// one step to the next: each step takes what the handles asked for, polls the master and
    /// does the one thing the poll returns
    async fn run_until_stopped(
        &mut self,
        io: &mut PhysLayer,
        session: &mut Session<'_, A>,
    ) -> Result<!, RunError> {
        loop {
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

    /// Take a handle message already queued, or else poll `session` and do the one thing it
    /// returns: write what it offers, handle the input it hands over, or read until something
    /// ends the read
    ///
    /// A shutdown already requested and a message already queued go before the poll, which can
    /// start a task, fail one whose response timed out and hand over the next input, each of
    /// which runs callbacks: so a shutdown or a disable that the application requested from a
    /// callback stops the session before any of them. Tasks that keep ending without a write or
    /// a read, as requests that can't be formatted do, reach the check as often as any other step
    async fn step(
        &mut self,
        io: &mut PhysLayer,
        session: &mut Session<'_, A>,
    ) -> Result<(), RunError> {
        if let Some(message) = self.messages.try_receive()? {
            return Ok(self.process(message, Target::Online(session))?);
        }
        match session.poll(self.clock.read()) {
            Action::Transmit { tx, deadline, .. } => self.transmit(io, tx, deadline).await?,
            // the time is read as the master hands the input over, before it's parsed and
            // logged, so the time a response arrived, which a time sync measures a round trip
            // with, doesn't include the time taken to parse it
            Action::Input { input, .. } => input.handle(self.clock.read()).await,
            Action::Wait { read, deadline, .. } => {
                // the next poll runs what was due, or processes what was read
                if let Wake::Message(message) = self.read(io, read, deadline).await? {
                    self.process(message, Target::Online(session))?;
                }
            }
            Action::Close { fault, .. } => return Err(fault.into()),
            // a task ended: the next step takes what the handles queued meanwhile
            Action::Repoll { .. } => {}
        }
        Ok(())
    }

    /// Read into the space `read` lends and tell the master what was read, unless a handle
    /// message, and with it a shutdown, or the deadline comes first. Biased, so a message wins
    /// over the deadline, and either over a read. A dropped read loses nothing: what was read
    /// stays in the core
    async fn read(
        &mut self,
        io: &mut PhysLayer,
        read: Read<'_, Core<A>>,
        deadline: Option<MonotonicTime>,
    ) -> Result<Wake<A>, RunError> {
        tokio::select! {
            biased;
            res = self.messages.receive() => Ok(Wake::Message(res?)),
            _ = self.clock.sleep_until(deadline) => Ok(Wake::Deadline),
            res = read_into(io, self.physical, read) => {
                res?;
                Ok(Wake::Read)
            }
        }
    }

    /// Write the bytes `tx` offers, a link-layer reply or the first frame of a transmission, and
    /// the frames that follow it. A write can block on a peer that stops reading. Unlike the
    /// outstation's, it can't process other handle messages: the write borrows the core, and with
    /// it the associations they update. Biased: a shutdown already requested writes nothing, and
    /// the write goes before the deadline, so a deadline that passed meanwhile doesn't end a
    /// connection whose write completes at once. A write still unfinished at the deadline the
    /// core offered with it ends the connection, as a shutdown does, so a write cut short is
    /// never followed by another. One race covers all the frames of a transmission: they only
    /// continue what was formatted, and never reach the scheduler. The core formatted and logged
    /// the first frame before this race, so a shutdown requested from the task's start callback
    /// leaves TX logs of a frame never written. A written frame starts the core's timers, which
    /// read no wall time
    async fn transmit(
        &mut self,
        io: &mut PhysLayer,
        tx: Transmit<'_, Core<A>>,
        deadline: Option<MonotonicTime>,
    ) -> Result<(), RunError> {
        let clock = self.clock;
        tokio::select! {
            biased;
            _ = self.messages.wait_for_shutdown() => Err(StopReason::Shutdown.into()),
            res = write_frames(io, self.physical, move || Now::new(clock.now(), None), tx) => {
                Ok(res?)
            }
            _ = clock.sleep_until(deadline) => Err(write_timed_out()),
        }
    }

    /// Process a handle message. Disabling communication returns [`StopReason::Disable`], as the
    /// outstation's does: it stops a session, and a caller waiting between sessions decides what it
    /// means there
    fn process(
        &mut self,
        message: Message<A>,
        target: Target<'_, '_, A>,
    ) -> Result<(), StopReason> {
        match message {
            Message::Master(msg) => self.process_master_message(msg, target.manage())?,
            Message::Request(address, request) => match target {
                Target::Online(session) => process_request(session, address, request),
                Target::Offline(master) => request.refuse(address, master.refusal(address)),
            },
            Message::Poll(msg) => process_poll_message(msg, target.manage(), self.clock),
        }
        Ok(())
    }

    fn process_master_message(
        &mut self,
        msg: MasterMsg<A>,
        mut manage: Management<'_, A, PromiseFamily>,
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
                let now = self.clock.now();
                let added = manage.add_association(address, destination, config, *app, now);
                promise.complete(added.map(|_| ()));
            }
            MasterMsg::RemoveAssociation(address) => {
                // the driver has no use for the application
                drop(manage.remove_association(address));
            }
            MasterMsg::SetDecodeLevel(level) => {
                self.physical = level.physical;
                manage.set_decode_level(level.core());
            }
            MasterMsg::GetDecodeLevel(promise) => {
                let core = manage.decode_level();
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

/// Process a poll message: an added poll's timer starts at the time `clock` tells. A handle that
/// demands or removes a poll is told only that its message was queued, so a poll that no longer
/// exists is only logged
fn process_poll_message<A: MasterApplication>(
    msg: PollMsg,
    mut manage: Management<'_, A, PromiseFamily>,
    clock: TokioClock,
) {
    match msg {
        PollMsg::Add(address, request, period, promise) => {
            promise.complete(manage.add_poll(address, request, period, clock.now()));
        }
        PollMsg::Demand(id) => {
            // the demand was only queued, so a stale handle would otherwise do nothing unseen
            if let Err(err) = manage.demand_poll(id) {
                tracing::warn!("{err}");
            }
        }
        PollMsg::Remove(id) => {
            if let Err(err) = manage.remove_poll(id) {
                tracing::debug!("{err}");
            }
        }
    }
}

/// What ended a read
enum Wake<A: MasterApplication> {
    /// a handle's message, to process once the read no longer borrows the session
    Message(Message<A>),
    /// the deadline the session gave passed
    Deadline,
    /// bytes were read, which the next poll processes
    Read,
}

/// What a handle message reaches: the master between sessions, or the session that runs it
enum Target<'a, 'b, A: MasterApplication> {
    Offline(&'b mut Core<A>),
    Online(&'b mut Session<'a, A>),
}

impl<'b, A: MasterApplication> Target<'_, 'b, A> {
    /// The management of the master the message reaches
    fn manage(self) -> Management<'b, A, PromiseFamily> {
        match self {
            Self::Offline(master) => master.manage(),
            Self::Online(session) => session.manage(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use dnp3_core::decode::DecodeLevel as CoreDecodeLevel;
    use dnp3_core::master::MasterSetup;

    use super::*;
    use crate::decode::{AppDecodeLevel, LinkDecodeLevel, TransportDecodeLevel};
    use crate::link::LinkErrorMode;
    use crate::master::tests::harness::link::{endpoint, MASTER};
    use crate::master::MasterConfig;
    use crate::util::channel::request_queue;
    use crate::util::test_support::{NullHandler, WallClockBound};

    /// A master on a stream with no associations
    fn core() -> Core<NullHandler> {
        let config = MasterConfig::new(endpoint(MASTER));
        Core::stream(&config, MasterSetup::new(), LinkErrorMode::Close)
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

    // catches a decode level set while the master runs that the driver reports but doesn't pass
    // to the core, which would go on logging what it sends at the old level
    #[test]
    fn a_decode_level_set_while_running_reaches_the_core() {
        let _bound = WallClockBound::new();
        let (_sender, messages) = request_queue(NonZeroUsize::MIN);
        let mut driver = driver(messages);
        let mut core = core();
        let mut session = core.begin_session(None);
        let level = DecodeLevel::new(
            AppDecodeLevel::ObjectHeaders,
            TransportDecodeLevel::Header,
            LinkDecodeLevel::Payload,
            PhysDecodeLevel::Data,
        );

        let set = Message::Master(MasterMsg::SetDecodeLevel(level));
        driver.process(set, Target::Online(&mut session)).unwrap();

        assert_eq!(
            session.manage().decode_level(),
            CoreDecodeLevel {
                application: AppDecodeLevel::ObjectHeaders,
                transport: TransportDecodeLevel::Header,
                link: LinkDecodeLevel::Payload,
            }
        );
    }
}
