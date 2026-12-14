// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The Tokio loop of an outstation's sessions, and the decode levels its handles set during and
//! between them

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;

use dnp3_core::driver::{Action, Input, Now};
use dnp3_core::outstation::Management;
use tokio::sync::Notify;
use tokio::task::coop::consume_budget;

use super::task::{Core, Session};
use crate::decode::DecodeLevel;
use crate::outstation::database::SilentDatabase;
use crate::outstation::OutstationApplication;
use crate::phys::{PhysLayer, PhysSettings};
use crate::session::io::{transmit, wait};
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::RunError;

/// What an outstation's sessions need besides the core: the clock, the database's change
/// notifications, the channel's run state and the decode levels its handles set, and how physical
/// I/O logs and how long it lets a write take
pub(super) struct Driver {
    clock: TokioClock,
    database_changes: Arc<Notify>,
    messages: RequestReceiver<DecodeLevel>,
    /// the core keeps the decode levels of the other layers
    phys: PhysSettings,
}

/// What a step leaves for the run to do, once nothing can replace the connection under it
enum Next<'a, A: OutstationApplication> {
    /// nothing but the next poll
    Poll,
    /// handle the input the core handed over
    Handle(Input<'a, Core<A>>),
    /// apply the decode level a handle set
    Apply(DecodeLevel),
}

impl Driver {
    pub(super) fn new(
        clock: TokioClock,
        database_changes: Arc<Notify>,
        messages: RequestReceiver<DecodeLevel>,
        phys: PhysSettings,
    ) -> Self {
        Self {
            clock,
            database_changes,
            messages,
            phys,
        }
    }

    /// The channel's run state and the decode levels the handles set, for the waits between
    /// sessions
    pub(super) fn messages(&mut self) -> &mut RequestReceiver<DecodeLevel> {
        &mut self.messages
    }

    /// Close the handles' queue and drop the messages in it
    pub(super) async fn close_and_drain(self) {
        self.messages.close_and_drain().await;
    }

    /// Run `session` until an error or a stop, or until the future `replaced` returns resolves
    /// while no input is being handled, and return what it resolved to. The session ends when this
    /// returns, or is dropped, after that future drops
    ///
    /// The loop keeps nothing from one step to the next: each step polls the core and does the
    /// one thing the poll returns. Writes and reads stay cancellable by `replaced` and by a
    /// disable or a shutdown, while input the core hands over is handled outside the race and
    /// always finishes before the session switches connections or stops
    // an `async fn` would add 24 bytes to the future of a session
    pub(super) fn run<'a, A, R, C, F>(
        &'a mut self,
        io: &'a mut PhysLayer,
        mut session: Session<'a, A>,
        replaced: F,
    ) -> impl Future<Output = Result<R, RunError>> + 'a
    where
        A: OutstationApplication,
        C: Future<Output = R> + 'a,
        F: FnOnce() -> C + 'a,
    {
        async move {
            // created here, not passed in, so the future isn't held twice
            let mut replaced = pin!(replaced());
            loop {
                // biased, so a connection that replaces this one wins before the core is polled
                let next = tokio::select! {
                    biased;
                    val = replaced.as_mut() => return Ok(val),
                    res = self.step(io, &mut session) => res?,
                };
                match next {
                    Next::Poll => (),
                    Next::Handle(input) => input.handle(now(self.clock)).await,
                    // here, since the step's result borrows the session
                    Next::Apply(level) => self.set_decode_level(level, session.manage()),
                }
                // a step can complete without waiting on anything that spends the budget, as when a
                // database change ends its read or it returns input whose callbacks are ready, so
                // steps that keep doing so would keep other tasks on the worker from running
                consume_budget().await;
            }
        }
    }

    /// Log at `level` from now on: its physical part here, the rest in the core `manage` reaches
    pub(super) fn set_decode_level<A: OutstationApplication>(
        &mut self,
        level: DecodeLevel,
        mut manage: Management<'_, A, SilentDatabase>,
    ) {
        tracing::info!("decode level changed to: {:?}", level);
        self.phys.level = level.physical;
        manage.set_decode_level(level.core());
    }

    /// Poll `session` and do the one thing it returns: write what it offers, wait until
    /// something ends the wait, or return the input it hands over for the caller to handle
    ///
    /// A disable or a shutdown is seen where the step writes or waits, and a decode level is
    /// taken where it waits. Neither is looked for before the poll, so a stop requested while the
    /// outstation works, from a callback too, takes effect a step later: the poll that follows
    /// can run a timer's callback, such as a confirm timeout, or hand over input already read.
    /// Every piece of the outstation's work ends in a write or a wait
    async fn step<'a, A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        session: &'a mut Session<'_, A>,
    ) -> Result<Next<'a, A>, RunError> {
        match session.poll(now(self.clock)) {
            Action::Transmit { tx, .. } => {
                transmit(&mut self.messages.run, io, self.phys, self.clock, tx).await?
            }
            Action::Input { input, .. } => return Ok(Next::Handle(input)),
            Action::Wait { read, deadline, .. } => {
                // a database change is a level-triggered hint: the next poll checks whether there
                // are events to send
                let wake = self.database_changes.notified();
                let (level, clock) = (self.phys.level, self.clock);
                let level =
                    wait(&mut self.messages, io, level, read, clock, deadline, wake).await?;
                // otherwise the next poll runs what was due, processes what was read, or sends
                // the events
                if let Some(level) = level {
                    return Ok(Next::Apply(level));
                }
            }
            Action::Close { fault, .. } => return Err(fault.into()),
        }
        Ok(Next::Poll)
    }
}

/// The time to pass the core: the outstation never reads the wall time
fn now(clock: TokioClock) -> Now {
    Now::new(clock.now(), None)
}
