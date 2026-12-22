// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The Tokio loop of a master's sessions, and the handle messages it takes during and between them

use std::future::Future;
use std::mem::DropGuard;

use dnp3_core::driver::Action;
use dnp3_core::master::{Complete, EmptyResponseFunction, Management, Master};
use tokio::task::coop::consume_budget;
use tokio::task::yield_now;

use crate::app::Shutdown;
use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::master::messages::{MasterMsg, Message, RequestMsg};
use crate::master::poll::PollMsg;
use crate::master::promise::PromiseFamily;
use crate::master::MasterApplication;
use crate::phys::{PhysLayer, PhysSettings};
use crate::session::io::{transmit, wait};
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::{RunError, StopReason};
use crate::util::run_state::RunObserver;

/// The core the driver runs, whose requesters wait on promises
pub(super) type Core<A> = Master<A, PromiseFamily>;

/// A session of the core the driver runs
pub(super) type Session<'a, A> = dnp3_core::master::Session<'a, A, PromiseFamily>;

/// What a master's sessions need besides the core: the clock, the channel's run state and the
/// handles' messages, and how physical I/O logs and how long it lets a write take
pub(super) struct Driver<A: MasterApplication> {
    clock: TokioClock,
    messages: RequestReceiver<Message<A>>,
    /// the core keeps the decode levels of the other layers
    phys: PhysSettings,
}

impl<A: MasterApplication> Driver<A> {
    pub(super) fn new(
        clock: TokioClock,
        messages: RequestReceiver<Message<A>>,
        phys: PhysSettings,
    ) -> Self {
        Self {
            clock,
            messages,
            phys,
        }
    }

    /// The channel's run state
    pub(super) fn run_state(&mut self) -> &mut RunObserver {
        &mut self.messages.run
    }

    /// The channel's run state, and the work of `master` while it has no session: processing each
    /// handle message at the time it's received, until every handle is gone. A request is refused,
    /// and anything else applies to the master
    pub(super) fn offline<'a>(
        &'a mut self,
        master: &'a mut Core<A>,
    ) -> (&'a mut RunObserver, impl Future<Output = Shutdown> + 'a) {
        let Self {
            clock,
            messages: RequestReceiver { run, queue },
            phys,
        } = self;
        let work = async move {
            while let Some(message) = queue.recv().await {
                process(message, Target::Offline(master), *clock, phys);
                // the caller looks at what it races this with before the next message, so that a
                // callback's shutdown leaves the messages behind it to fail with `Shutdown`
                yield_now().await;
            }
            Shutdown::default()
        };
        (run, work)
    }

    /// Run `session` until an error or a stop ends it, then end it: settle the task in progress, as
    /// `Session::end` does, failing it with what stopped it unless its final response, or the
    /// fragment its read handler aborted a read on, was processed, then fail the queued requests.
    /// Returns what stopped it. An I/O or link failure becomes a shutdown if one is pending once
    /// the session has ended, as when the failed task's callbacks requested it, so the connection
    /// doesn't wait to retry. [`Self::close_and_drain`] fails the handles' requests
    // an `async fn` would add 24 bytes to the future of a session
    pub(super) fn run<'a>(
        &'a mut self,
        io: &'a mut PhysLayer,
        mut session: Session<'a, A>,
    ) -> impl Future<Output = RunError> + 'a {
        async move {
            let Err(err) = self.run_until_stopped(io, &mut session).await;
            session.end(err.into());
            match err {
                // what stopped the session is reported as it is: after a disable the listener
                // hears `Disabled`, and the wait to be enabled then sees the shutdown
                RunError::Stop(_) => err,
                RunError::Link(_) | RunError::Io(_) => match self.messages.run.stop() {
                    Some(StopReason::Shutdown) => RunError::Stop(StopReason::Shutdown),
                    _ => err,
                },
            }
        }
    }

    /// Run `session` until an error or a stop, which it returns. The loop keeps nothing from one
    /// step to the next: each step polls the master and does the one thing the poll returns
    async fn run_until_stopped(
        &mut self,
        io: &mut PhysLayer,
        session: &mut Session<'_, A>,
    ) -> Result<!, RunError> {
        loop {
            self.step(io, session).await?;
            // a step can complete without waiting on anything that spends the budget, as when it
            // handles input whose callbacks are ready, so steps that keep doing so would keep
            // other tasks on the worker from running
            consume_budget().await;
        }
    }

    /// Close the handles' queue and drop the messages in it, failing their requests
    pub(super) async fn close_and_drain(self) {
        self.messages.close_and_drain().await;
    }

    /// Poll `session` and do the one thing it returns: write what it offers, handle the input it
    /// hands over, or read until something ends the read
    ///
    /// A disable or a shutdown is seen where the step writes or reads, and a handle message is
    /// taken where it reads. Neither is looked for before the poll, so one requested while the
    /// master works, from a callback too, takes effect a step later: the poll that follows can
    /// hand over input already read, fail a task whose response timed out or start the next one.
    /// Every piece of the master's work ends in a write or a read: a task that fails without
    /// either, as a request that can't be formatted does, ends in a read whose deadline is due
    /// already
    async fn step(
        &mut self,
        io: &mut PhysLayer,
        session: &mut Session<'_, A>,
    ) -> Result<(), RunError> {
        match session.poll(self.clock.read()) {
            Action::Transmit { tx, .. } => {
                transmit(&mut self.messages.run, io, self.phys, self.clock, tx).await?
            }
            // the time is read as the master hands the input over, before it's parsed and
            // logged, so the time a response arrived, which a time sync measures a round trip
            // with, doesn't include the time taken to parse it
            Action::Input { input, .. } => input.handle(self.clock.read()).await,
            Action::Wait { read, deadline, .. } => {
                let (level, clock) = (self.phys.level, self.clock);
                let RequestReceiver { run, queue } = &mut self.messages;
                let message =
                    match wait(run, io, level, read, clock, deadline, queue.recv()).await? {
                        Some(message) => Some(message.ok_or(Shutdown::default())?),
                        // a queued message is taken with each read, so a peer that keeps the
                        // socket readable can't starve the handles
                        None => self.messages.take_ready().await,
                    };
                // otherwise the next poll runs what was due, or processes what was read
                if let Some(message) = message {
                    process(message, Target::Online(session), clock, &mut self.phys);
                }
            }
            Action::Close { fault, .. } => return Err(fault.into()),
        }
        Ok(())
    }
}

/// Process a handle message at the time `clock` reads. `phys` holds the physical part of the
/// decode level
fn process<A: MasterApplication>(
    message: Message<A>,
    target: Target<'_, '_, A>,
    clock: TokioClock,
    phys: &mut PhysSettings,
) {
    match message {
        Message::Master(msg) => process_master_message(msg, target.manage(), clock, phys),
        Message::Request(address, request) => match target {
            Target::Online(session) => process_request(session, address, request),
            Target::Offline(master) => request.refuse(address, master.refusal(address)),
        },
        Message::Poll(msg) => process_poll_message(msg, target.manage(), clock),
    }
}

fn process_master_message<A: MasterApplication>(
    msg: MasterMsg<A>,
    mut manage: Management<'_, A, PromiseFamily>,
    clock: TokioClock,
    phys: &mut PhysSettings,
) {
    match msg {
        MasterMsg::AddAssociation(address, destination, config, app, promise) => {
            let added = manage.add_association(address, destination, config, *app, clock.now());
            promise.complete(added.map(|_| ()));
        }
        MasterMsg::RemoveAssociation(address) => {
            // the driver has no use for the application
            drop(manage.remove_association(address));
        }
        MasterMsg::SetDecodeLevel(level) => {
            phys.level = level.physical;
            manage.set_decode_level(level.core());
        }
        MasterMsg::GetDecodeLevel(promise) => {
            let core = manage.decode_level();
            promise.complete(Ok(DecodeLevel::from_parts(core, phys.level)));
        }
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

    use dnp3_core::decode::DecodeLevel as CoreDecodeLevel;
    use dnp3_core::master::MasterSetup;

    use super::*;
    use crate::decode::{AppDecodeLevel, LinkDecodeLevel, PhysDecodeLevel, TransportDecodeLevel};
    use crate::link::LinkErrorMode;
    use crate::master::tests::harness::link::{endpoint, MASTER};
    use crate::master::MasterConfig;
    use crate::phys::DEFAULT_WRITE_TIMEOUT;
    use crate::util::test_support::{NullHandler, WallClockBound};

    /// A master on a stream with no associations
    fn core() -> Core<NullHandler> {
        let config = MasterConfig::new(endpoint(MASTER));
        Core::stream(&config, MasterSetup::new(), LinkErrorMode::Close)
    }

    // catches a decode level set while the master runs that the driver reports but doesn't pass
    // to the core, which would go on logging what it sends at the old level
    #[test]
    fn a_decode_level_set_while_running_reaches_the_core() {
        let _bound = WallClockBound::new();
        let mut phys = PhysSettings {
            level: PhysDecodeLevel::Nothing,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
        };
        let mut core = core();
        let mut session = core.begin_session(None);
        let level = DecodeLevel::new(
            AppDecodeLevel::ObjectHeaders,
            TransportDecodeLevel::Header,
            LinkDecodeLevel::Payload,
            PhysDecodeLevel::Data,
        );

        let set = Message::Master(MasterMsg::SetDecodeLevel(level));
        let target = Target::Online(&mut session);
        process(set, target, TokioClock::new(), &mut phys);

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
