// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The Tokio loop of an outstation's sessions

use std::future::Future;
use std::pin::pin;

use dnp3_core::driver::{Action, Input, Now};
use dnp3_core::outstation::Management;
use tokio::task::coop::consume_budget;

use super::task::{Core, Session};
use crate::decode::DecodeLevel;
use crate::outstation::database::SharedDatabase;
use crate::outstation::handle::ChannelObserver;
use crate::outstation::OutstationApplication;
use crate::phys::{PhysLayer, PhysSettings};
use crate::session::io::{transmit, wait};
use crate::util::clock::TokioClock;
use crate::util::lifecycle::RunError;
use crate::util::run_state::RunObserver;

/// What an outstation's sessions need besides the core: the clock, what the channel's handles set
/// and change, and how physical I/O logs and how long it lets a write take
pub(super) struct Driver {
    clock: TokioClock,
    channel: ChannelObserver,
    /// the core keeps the decode levels of the other layers
    phys: PhysSettings,
}

/// What a step leaves for the run to do, once nothing can replace the connection under it
enum Next<'a, A: OutstationApplication> {
    /// nothing but the next poll
    Poll,
    /// handle the input the core handed over
    Handle(Input<'a, Core<A>>),
}

impl Driver {
    pub(super) fn new(clock: TokioClock, channel: ChannelObserver, phys: PhysSettings) -> Self {
        Self {
            clock,
            channel,
            phys,
        }
    }

    /// The channel's run state
    pub(super) fn run_state(&mut self) -> &mut RunObserver {
        &mut self.channel.run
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
                }
                // a step can complete without waiting on anything that spends the budget, as when a
                // database change ends its read or it returns input whose callbacks are ready, so
                // steps that keep doing so would keep other tasks on the worker from running
                consume_budget().await;
            }
        }
    }

    /// Log at `level` from now on: its physical part here, the rest in the core `manage` reaches
    fn set_decode_level<A: OutstationApplication>(
        &mut self,
        level: DecodeLevel,
        mut manage: Management<'_, A, SharedDatabase>,
    ) {
        tracing::info!("decode level changed to: {:?}", level);
        self.phys.level = level.physical;
        manage.set_decode_level(level.core());
    }

    /// Poll `session` and do the one thing it returns: write what it offers, wait until
    /// something ends the wait, or return the input it hands over for the caller to handle
    ///
    /// A decode level set since the last step applies before the poll, so to everything the step
    /// logs, except what an idle wait reads as the level is set. A disable or a shutdown is seen
    /// where the step writes or waits. It isn't looked for before the poll, so a stop requested
    /// while the outstation works, from a callback too, takes effect a step later: the poll that
    /// follows can run a timer's callback, such as a confirm timeout, or hand over input already
    /// read. Every piece of the outstation's work ends in a write or a wait
    async fn step<'a, A: OutstationApplication>(
        &mut self,
        io: &mut PhysLayer,
        session: &'a mut Session<'_, A>,
    ) -> Result<Next<'a, A>, RunError> {
        if let Some(level) = self.channel.take_level() {
            self.set_decode_level(level, session.manage());
        }
        match session.poll(now(self.clock)) {
            Action::Transmit { tx, .. } => {
                transmit(&mut self.channel.run, io, self.phys, self.clock, tx).await?
            }
            Action::Input { input, .. } => return Ok(Next::Handle(input)),
            Action::Wait { read, deadline, .. } => {
                // a hint: the next step looks for a decode level, and its poll checks whether there
                // are events to send
                let ChannelObserver { run, changes, .. } = &mut self.channel;
                let wake = changes.notified();
                // whatever ends the wait, the next step takes a decode level, runs what was due,
                // processes what was read, or sends the events
                wait(run, io, self.phys.level, read, self.clock, deadline, wake).await?;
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

#[cfg(test)]
mod test_access {
    use super::*;
    use crate::decode::PhysDecodeLevel;

    impl Driver {
        /// The level physical I/O logs at
        pub(in crate::outstation::session) fn phys_level(&self) -> PhysDecodeLevel {
            self.phys.level
        }
    }
}
