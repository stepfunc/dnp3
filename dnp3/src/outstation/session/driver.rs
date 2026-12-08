// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The Tokio loop of an outstation's sessions, and the handle messages it takes during and between
//! them

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;

use dnp3_core::driver::{Action, Input, MonotonicTime, Now, Read, Transmit};
use tokio::sync::Notify;
use tokio::task::coop::consume_budget;

use super::task::{Core, Session};
use crate::decode::DecodeLevel;
use crate::outstation::messages::OutstationMessage;
use crate::outstation::OutstationApplication;
use crate::phys::PhysLayer;
use crate::session::io::{read_into, write_frames, write_timed_out};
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

/// What ended a read
enum Wake {
    /// a handle message, which the step processes
    Message(OutstationMessage),
    /// the deadline the core returned, which the next poll runs
    Deadline,
    /// a change to the database, a level-triggered hint: the next poll checks whether there are
    /// unsolicited events to send
    DatabaseChange,
    /// bytes were read, which the next poll processes
    Read,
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
    /// The loop keeps nothing from one step to the next: each step takes what the handles asked
    /// for, polls the core and does the one thing the poll returns. Writes and reads stay
    /// cancellable by `replaced` and by stop messages, while input the core hands over is handled
    /// outside the race and always finishes before the session switches connections or shuts down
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

    /// Take a handle message already queued, or else poll `session` and do the one thing it
    /// returns: write what it offers, read until something ends the read, or return the input it
    /// hands over for the caller to handle
    ///
    /// A shutdown already requested and a message already queued go before the poll, which can
    /// run a timer's callback, such as a confirm timeout, and hand over the next input: so a
    /// shutdown or a disable that the application requested while it handled the last input
    /// stops the session before either. It's checked inside the replacement race, so a replacing
    /// connection still wins
    async fn step<'a, A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        session: &'a mut Session<'_, A>,
    ) -> Result<Option<Input<'a, Core<A>>>, RunError> {
        if let Some(message) = self.messages.try_receive()? {
            self.process(message)?;
            return Ok(None);
        }
        // the driver owns the decode level, since a message can change it during a write that
        // borrows the core: the core gets its part before each poll
        session.manage().set_decode_level(self.decode_level.core());
        match session.poll(now(self.clock)) {
            Action::Transmit { tx, deadline, .. } => self.transmit(io, tx, deadline).await?,
            Action::Input { input, .. } => return Ok(Some(input)),
            Action::Wait { read, deadline, .. } => {
                // the next poll runs what was due, processes what was read, or sends the events
                if let Wake::Message(message) = self.read(io, read, deadline).await? {
                    self.process(message)?;
                }
            }
            Action::Close { fault, .. } => return Err(fault.into()),
        }
        Ok(None)
    }

    /// Write the bytes `tx` offers, a link-layer reply or the first frame of a transmission, and
    /// the frames that follow it. A write can block on a peer that stops reading. Biased: a
    /// shutdown or disable already requested writes nothing, and the write goes before the
    /// deadline, so a deadline that passed meanwhile doesn't end a connection whose write
    /// completes at once. A write still unfinished at the deadline the core offered with it ends
    /// the connection, as a stop does, so a write cut short is never followed by another. Other
    /// messages are taken while it waits, and a decode level they change applies to the core from
    /// the next poll. One race covers all the frames of a transmission, which is cheaper than one
    /// per frame, and nothing else needs to run between them
    async fn transmit<A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        tx: Transmit<'_, Core<A>>,
        deadline: Option<MonotonicTime>,
    ) -> Result<(), RunError> {
        let physical = self.decode_level.physical;
        let clock = self.clock;
        tokio::select! {
            biased;
            stop = self.wait_for_stop() => Err(stop.into()),
            res = write_frames(io, physical, move || now(clock), tx) => Ok(res?),
            _ = clock.sleep_until(deadline) => Err(write_timed_out()),
        }
    }

    /// Read into the space `read` lends and tell the core what was read, unless a handle message,
    /// and with it a shutdown, or the deadline comes first. Biased: a message, then the deadline,
    /// then the read, then a database change, which ends the read only when nothing else is
    /// ready. A dropped read loses nothing: what was read stays in the core
    async fn read<A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        read: Read<'_, Core<A>>,
        deadline: Option<MonotonicTime>,
    ) -> Result<Wake, RunError> {
        tokio::select! {
            biased;
            res = self.messages.receive() => Ok(Wake::Message(res?)),
            _ = self.clock.sleep_until(deadline) => Ok(Wake::Deadline),
            res = read_into(io, self.decode_level.physical, read) => {
                res?;
                Ok(Wake::Read)
            }
            _ = self.database_changes.notified() => Ok(Wake::DatabaseChange),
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
