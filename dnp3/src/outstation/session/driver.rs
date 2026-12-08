// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The Tokio loop of an outstation's sessions, and the handle messages it takes during and between
//! them

use std::future::Future;
use std::ops::ControlFlow;
use std::pin::pin;
use std::sync::Arc;

use dnp3_core::driver::{
    Input, MonotonicTime, Now, Output, Read, Receive, ReceiveStep, Reply, Transmit,
};
use tokio::sync::Notify;
use tokio::task::coop::consume_budget;

use super::task::{Core, Session};
use crate::decode::DecodeLevel;
use crate::outstation::messages::OutstationMessage;
use crate::outstation::OutstationApplication;
use crate::phys::PhysLayer;
use crate::session::io::{read_into, reply_timed_out, write_frames, write_reply};
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// What an outstation's sessions need besides the core: the clock, the database's change
/// notifications, the handles' messages, whether communication is enabled, and the decode level
pub(super) struct Driver {
    clock: TokioClock,
    database_changes: Arc<Notify>,
    messages: RequestReceiver<OutstationMessage>,
    enabled: Enabled,
    /// all of it: a level a message changes while a write borrows the core reaches the core at
    /// the next step
    decode_level: DecodeLevel,
}

/// What ended a wait
enum Wake<'a, A: OutstationApplication> {
    /// a handle message, which the step processes
    Message(OutstationMessage),
    /// the deadline the core returned, which the next poll runs
    Deadline,
    /// a change to the database, a level-triggered hint: the next poll checks whether there are
    /// unsolicited events to send
    DatabaseChange,
    /// input from the receive side, which the step hands to the core
    Input(Input<'a, Core<A>>),
}

impl Driver {
    pub(super) fn new(
        clock: TokioClock,
        database_changes: Arc<Notify>,
        messages: RequestReceiver<OutstationMessage>,
        enabled: Enabled,
        decode_level: DecodeLevel,
    ) -> Self {
        Self {
            clock,
            database_changes,
            messages,
            enabled,
            decode_level,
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

    /// Receive and process the next handle message while there is no session
    pub(super) async fn next_message(&mut self) -> Result<(), StopReason> {
        let message = self.messages.receive().await?;
        self.process(message)
    }

    /// Close the handles' queue and drop the messages in it
    pub(super) async fn close_and_drain(self) {
        self.messages.close_and_drain().await;
    }

    /// Run `session` until an error, or until `replaced` resolves while no input is being
    /// handled, and return what it resolved to. The session ends when this returns, or is
    /// dropped, after `replaced` drops
    ///
    /// Writes and waits stay cancellable by `replaced` and by stop messages, while input the
    /// receive side yields is handled outside the race and always finishes before the session
    /// switches connections or shuts down. Each step checks for a shutdown before it polls the
    /// core, and a wait checks again before its receive side hands over input it already holds
    pub(super) async fn run<A: OutstationApplication, R, C: Future<Output = R>>(
        &mut self,
        io: &mut PhysLayer,
        mut session: Session<'_, A>,
        replaced: C,
    ) -> Result<R, RunError> {
        let mut replaced = pin!(replaced);
        loop {
            // biased, so a connection that replaces this one wins before the core is polled
            let input = tokio::select! {
                biased;
                val = replaced.as_mut() => return Ok(val),
                res = self.step(io, &mut session) => res?,
            };
            if let Some(input) = input {
                input.handle(now(self.clock)).await;
            }
            // a step can complete without waiting, as when it takes a queued handle message, so
            // a queue that stays ready would keep other tasks on the worker from running
            consume_budget().await;
        }
    }

    /// Poll `session` and do what it asks: write what it offers, or wait and act on what ended the
    /// wait, returning the input the receive side yielded, if any, for the caller to handle
    async fn step<'a, A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        session: &'a mut Session<'_, A>,
    ) -> Result<Option<Input<'a, Core<A>>>, RunError> {
        // the driver owns the decode level, since a message can change it during a write that
        // borrows the core: the core gets its part before each poll
        session.manage().set_decode_level(self.decode_level.core());
        // polling the core can run its timers' callbacks, such as a confirm timeout, so a
        // shutdown requested since the last step stops the session first. It's checked inside the
        // replacement race, so a replacing connection still wins
        if self.messages.is_shutdown() {
            return Err(RunError::Stop(StopReason::Shutdown));
        }
        let wake = match session.poll(now(self.clock)) {
            Output::Transmit { tx, .. } => {
                self.transmit(io, tx).await?;
                return Ok(None);
            }
            Output::Wait {
                receive, deadline, ..
            } => self.wait(io, receive, deadline).await?,
        };
        match wake {
            Wake::Message(message) => self.process(message)?,
            // the next poll runs what was due, or sends the events
            Wake::Deadline | Wake::DatabaseChange => {}
            Wake::Input(input) => return Ok(Some(input)),
        }
        Ok(None)
    }

    /// Write the transmission whose first bytes `tx` offers. A write can block on a peer that
    /// stops reading. Biased, so a shutdown or disable already requested writes nothing. Other
    /// messages are taken while it waits, and a decode level they change applies to the core from
    /// the next transmission. One race covers all the frames of a transmission, which is cheaper
    /// than one per frame, and nothing else needs to run between them
    async fn transmit<A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        tx: Transmit<'_, Core<A>>,
    ) -> Result<(), RunError> {
        let physical = self.decode_level.physical;
        let clock = self.clock;
        tokio::select! {
            biased;
            stop = self.wait_for_stop() => Err(stop.into()),
            res = write_frames(io, physical, move || now(clock), tx) => Ok(res?),
        }
    }

    /// Wait until a handle message, the deadline, a database change or input from the receive
    /// token `receive` ends the wait, and return which. A message already queued, a requested
    /// shutdown and a deadline already passed go before anything the receive side holds, such as
    /// input buffered behind the input just handled. The deadline check matters only if the clock
    /// moved since the poll
    async fn wait<'a, A: OutstationApplication>(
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
    /// wait. Biased: a message, then the deadline, then the read, then a database change, which
    /// ends the wait only when nothing else is ready. A dropped read loses nothing: what was read
    /// stays in the core
    async fn read<'a, A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        read: Read<'a, Core<A>>,
        deadline: Option<MonotonicTime>,
    ) -> Result<ControlFlow<Wake<'a, A>, Receive<'a, Core<A>>>, RunError> {
        tokio::select! {
            biased;
            res = self.messages.receive() => Ok(ControlFlow::Break(Wake::Message(res?))),
            _ = self.clock.sleep_until(deadline) => Ok(ControlFlow::Break(Wake::Deadline)),
            res = read_into(io, self.decode_level.physical, read) => Ok(ControlFlow::Continue(res?)),
            _ = self.database_changes.notified() => Ok(ControlFlow::Break(Wake::DatabaseChange)),
        }
    }

    /// Write the link-layer reply `reply` holds, returning the receive token it continues. A reply
    /// is finished before anything else: only a stop, a replacing connection (the caller's race),
    /// or its wait's deadline ends the write, and each ends the connection, so a write cut short is
    /// never followed by another. Other messages are taken while it waits. The write goes before
    /// the deadline, so a deadline that passed while reading doesn't end a connection whose reply
    /// completes at once
    async fn reply<'a, A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        reply: Reply<'a, Core<A>>,
        deadline: Option<MonotonicTime>,
    ) -> Result<Receive<'a, Core<A>>, RunError> {
        let physical = self.decode_level.physical;
        let clock = self.clock;
        tokio::select! {
            biased;
            stop = self.wait_for_stop() => Err(stop.into()),
            res = write_reply(io, physical, reply) => Ok(res?),
            _ = clock.sleep_until(deadline) => Err(reply_timed_out()),
        }
    }

    /// Process a handle message. Disabling communication returns [`StopReason::Disable`], as the
    /// master's does: it stops a session, and a caller waiting between sessions decides what it
    /// means there
    fn process(&mut self, message: OutstationMessage) -> Result<(), StopReason> {
        match message {
            OutstationMessage::Enable => {
                tracing::info!("enable communication");
                self.enabled = Enabled::Yes;
                Ok(())
            }
            OutstationMessage::Disable => {
                tracing::info!("disable communication");
                self.enabled = Enabled::No;
                Err(StopReason::Disable)
            }
            OutstationMessage::SetDecodeLevel(level) => {
                tracing::info!("decode level changed to: {:?}", level);
                self.decode_level = level;
                Ok(())
            }
        }
    }

    /// Process handle messages until one stops the session
    async fn wait_for_stop(&mut self) -> StopReason {
        loop {
            if let Err(stop) = self.next_message().await {
                return stop;
            }
        }
    }
}

/// The time to pass the core: the outstation never reads the wall time
fn now(clock: TokioClock) -> Now {
    Now::new(clock.now(), None)
}
