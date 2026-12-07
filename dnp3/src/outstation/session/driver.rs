// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The Tokio loop of an outstation's sessions, and the handle messages it takes during and between
//! them

use std::future::Future;
use std::ops::ControlFlow;
use std::sync::Arc;

use dnp3_core::driver::{Input, MonotonicTime, Now, Output, Receive, ReceiveStep, Transmit};
use tokio::sync::Notify;

use super::task::Core;
use crate::decode::DecodeLevel;
use crate::outstation::messages::OutstationMessage;
use crate::outstation::OutstationApplication;
use crate::phys::PhysLayer;
use crate::session::io::{read_into, reply_timed_out, write_frames, write_reply};
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// Tokio clock, database notifications, and handle control owned separately from
/// [`Outstation`] so transmit and wait steps can run while borrows into the core are live.
pub(super) struct Driver {
    clock: TokioClock,
    database_changes: Arc<Notify>,
    control: TaskControl,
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
            control: TaskControl {
                messages,
                enabled,
                decode_level,
            },
        }
    }

    pub(super) fn enabled(&self) -> Enabled {
        self.control.enabled
    }

    /// True once shutdown is requested, or every handle is dropped
    pub(super) fn is_shutdown(&self) -> bool {
        self.control.messages.is_shutdown()
    }

    /// An observer of the shutdown signal, for waits outside the session
    pub(super) fn shutdown_listener(&self) -> ShutdownListener {
        self.control.messages.listener()
    }

    /// Process the next handle message while there is no session
    pub(super) async fn next_message(&mut self) -> Result<(), StopReason> {
        self.control.next_message().await
    }

    /// Close the handles' queue and drop the messages in it
    pub(super) async fn close_and_drain(self) {
        self.control.messages.close_and_drain().await;
    }

    /// Poll the core, write the transmission it offers or run its receive side, and hand it any
    /// input the receive side yields, unless `cancel` resolves first
    pub(super) async fn step<A: OutstationApplication, R, F: Future<Output = R>>(
        &mut self,
        io: &mut PhysLayer,
        core: &mut Core<A>,
        cancel: F,
    ) -> Result<ControlFlow<R>, RunError> {
        // a level changed while a transmission was written applies from the next one
        core.set_decode_level(self.control.decode_level.core());
        let clock = self.clock;
        let io_step = async {
            // polling the core can run its timers' callbacks, such as a confirm timeout, so a
            // shutdown requested since the last step stops the session first. It's checked inside
            // the race, so a replacing connection still wins
            if self.control.messages.is_shutdown() {
                return Err(RunError::Stop(StopReason::Shutdown));
            }
            match core.poll(now(clock)) {
                Output::Transmit { tx, .. } => {
                    self.transmit(io, tx).await?;
                    Ok(None)
                }
                Output::Wait {
                    receive, deadline, ..
                } => self.wait(io, receive, deadline).await,
            }
        };

        // biased, so a connection that replaces this one wins before the core is polled
        let input = tokio::select! {
            biased;
            val = cancel => return Ok(ControlFlow::Break(val)),
            res = io_step => res?,
        };

        if let Some(input) = input {
            // input the receive side yields is handled at once, outside the race, and runs to
            // completion before switching TCP connections or shutting down
            input.handle(now(clock)).await;
        }

        Ok(ControlFlow::Continue(()))
    }

    /// Write the transmission whose first bytes `tx` offers
    async fn transmit<A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        tx: Transmit<'_, Core<A>>,
    ) -> Result<(), RunError> {
        // a write can block on a peer that stops reading. Biased, so a shutdown or disable already
        // requested writes nothing. Other messages are taken while it waits, and a decode level
        // they change applies to the core from the next transmission. One race covers all the
        // frames of a transmission, which is cheaper than one per frame, and nothing else needs
        // to run between them
        let level = self.control.decode_level.physical;
        let clock = self.clock;
        let write_result = tokio::select! {
            biased;
            stop = self.control.wait_for_stop() => return Err(stop.into()),
            res = write_frames(io, level, move || now(clock), tx) => res,
        };

        write_result?;
        Ok(())
    }

    /// Step the receive token `receive` until it yields input, or until the next handle message,
    /// timer deadline or database change
    ///
    /// Database wakeups are level-triggered hints: returning `Ok(None)` lets the next
    /// `Outstation::poll` re-check whether unsolicited events can be sent.
    async fn wait<'a, A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        mut receive: Receive<'a, Core<A>>,
        deadline: Option<MonotonicTime>,
    ) -> Result<Option<Input<'a, Core<A>>>, RunError> {
        // a message already queued, a requested shutdown, and a deadline already passed go
        // before anything the receive side holds, such as input buffered behind the input just
        // handled. The deadline check matters only if the clock moved since the poll
        if let Some(res) = self.control.next_queued_message() {
            res?;
            return Ok(None);
        }
        if self.clock.has_passed(deadline) {
            return Ok(None);
        }
        let level = self.control.decode_level.physical;
        loop {
            receive = match receive.step() {
                // a reply is finished before anything else: only a stop, a replacing connection
                // (the caller's race), or its wait's deadline ends it, and each ends the
                // connection, so a write cut short is never followed by another. Other messages
                // are taken while it waits. The write goes before the deadline, so a deadline that
                // passed while reading doesn't end a connection whose reply completes at once
                ReceiveStep::Reply { reply, .. } => tokio::select! {
                    biased;
                    stop = self.control.wait_for_stop() => return Err(stop.into()),
                    res = write_reply(io, level, reply) => res?,
                    _ = self.clock.sleep_until(deadline) => return Err(reply_timed_out()),
                },
                // biased, so a handle message, and with it a shutdown, wins over input or a
                // deadline. A dropped read loses nothing: what was read stays in the core
                ReceiveStep::Read { read, .. } => tokio::select! {
                    biased;
                    res = self.control.next_message() => {
                        res?;
                        return Ok(None);
                    }
                    _ = self.clock.sleep_until(deadline) => return Ok(None),
                    res = read_into(io, level, read) => res?,
                    _ = self.database_changes.notified() => return Ok(None),
                },
                ReceiveStep::Input { input, .. } => return Ok(Some(input)),
                ReceiveStep::Close { fault, .. } => return Err(fault.into()),
            };
        }
    }
}

/// The time to pass the core: the outstation never reads the wall time
fn now(clock: TokioClock) -> Now {
    Now::new(clock.now(), None)
}

/// Handle-driven control state kept separate from I/O so `tokio::select!` can borrow it alongside
/// reads and writes.
struct TaskControl {
    messages: RequestReceiver<OutstationMessage>,
    enabled: Enabled,
    decode_level: DecodeLevel,
}

impl TaskControl {
    async fn next_message(&mut self) -> Result<(), StopReason> {
        let message = self.messages.receive().await?;
        self.process(message)
    }

    /// Process the message already queued, if there is one, or fail once shutdown is requested
    fn next_queued_message(&mut self) -> Option<Result<(), StopReason>> {
        match self.messages.try_receive() {
            Ok(message) => Some(self.process(message?)),
            Err(shutdown) => Some(Err(shutdown.into())),
        }
    }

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

    async fn wait_for_stop(&mut self) -> StopReason {
        loop {
            if let Err(stop) = self.next_message().await {
                return stop;
            }
        }
    }
}
