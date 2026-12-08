// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The tokens that pass I/O between a master or outstation and your code, the same for both: what
//! `poll` returns, the next bytes to write, the space to read into, and the input to handle
//!
//! Each token borrows the core, so nothing else reaches it while a write or a read is underway.
//! What differs between cores is behind [`CoreOps`], which stays private: your I/O code reaches a
//! core only through the tokens' operations, each of which takes the token that allows it. Each
//! core handles its own [`Input`].

use tracing::Span;

use crate::driver::PhysAddr;
use crate::link::constant::LINK_HEADER_LENGTH;
use crate::link::error::LinkFault;
use crate::transport::reader::{Frame, Offer, ReceiveStep, Stack};
use crate::transport::writer::Chunk;
use crate::util::clock::{MonotonicTime, Now};

/// What the tokens need from a core
pub(crate) trait CoreOps: Sized {
    /// The core's stack
    fn stack(&self) -> &Stack;

    /// The core's stack, and the span the receive side logs in
    fn parts(&mut self) -> (&mut Stack, &Span);

    /// The frame the last poll offered was written at `now`. Returns true while the transmission
    /// has frames left; after its last frame, commits it.
    fn frame_written(&mut self, now: Now) -> bool;

    /// The core is polled at `now`: take the time, and run nothing. A poll that only offers a
    /// link-layer reply goes no further, and still counts as the core's last entry.
    fn enter(&mut self, now: Now);

    /// When the wait the core is in ends, if it's in one that has a deadline: what the write of
    /// a link-layer reply holds up. Changes nothing.
    fn deadline(&self) -> Option<MonotonicTime>;

    /// Run the core's phase at the time it was entered at. A phase that takes input first has
    /// the receive side process the frames read so far, and returns what they give it; only then
    /// does it run its timers and staged output. No link-layer reply is owed when this is called.
    fn run(&mut self) -> PollOutcome;
}

/// A DNP3 master or outstation, borrowed by the I/O tokens
///
/// In [`Action<'_, C>`](Action) and the other tokens, `C` is the
/// [`Master`](crate::master::Master) or [`Outstation`](crate::outstation::Outstation) whose session
/// you polled. Each of the tokens' operations takes the token that allows it, so your I/O code
/// performs them only in the order the core hands out the tokens. The trait is sealed: only this
/// crate's two cores implement it. Use it as the bound of I/O helpers shared by both.
#[expect(
    private_bounds,
    reason = "the private supertrait seals Core and gives the tokens the raw I/O operations"
)]
pub trait Core: CoreOps {}

/// What a core's `poll` returns: the one thing for your I/O code to do before it polls again
#[must_use]
pub enum Action<'a, C: Core> {
    /// Write the bytes `tx` offers, then call [`Transmit::written`]: a link-layer reply the core
    /// owes, or the next frame of what the core initiates.
    ///
    /// Race the write only against a request to stop, and against `deadline` if there is one. A
    /// write cut short leaves part of a frame on the wire, so end the connection after one.
    /// Anything else waits for the write, or is handled without cancelling it.
    #[non_exhaustive]
    Transmit {
        /// the bytes to write
        tx: Transmit<'a, C>,
        /// if the write hasn't finished by then, end the connection. Only a link-layer reply has
        /// one: when the wait the core is in ends, since its write holds up what is due then. A
        /// frame of what the core initiates has none, nor has a reply while the core has no
        /// deadline to wait for: how long those writes may take is left to your I/O code
        deadline: Option<MonotonicTime>,
    },
    /// A fragment or link-layer message is ready: run the future its `handle` returns to
    /// completion, and never race it.
    ///
    /// The future runs the application's callbacks, and dropping it partway cuts them off: a
    /// master drops the task in progress without reporting it. A request to stop waits until
    /// the future finishes.
    #[non_exhaustive]
    Input {
        /// the input for the core
        input: Input<'a, C>,
    },
    /// Nothing to write or handle now: read into the space `read` lends until bytes arrive, the
    /// deadline passes if there is one, or something outside the core needs it, and call
    /// [`Read::received`] with what was read, if anything.
    ///
    /// This is the one action to race freely: against bytes, the deadline, a request to queue,
    /// a request to stop or a changed database. Dropping the read loses nothing.
    #[non_exhaustive]
    Wait {
        /// the read to make
        read: Read<'a, C>,
        /// when to poll again if nothing else happens first. It can be due already, as early as
        /// the time the core was polled at: the core then has more to do once it's given the
        /// time again, so poll again at once
        deadline: Option<MonotonicTime>,
    },
    /// A malformed frame ends the session
    #[non_exhaustive]
    Close {
        /// what was wrong with the frame
        fault: LinkFault,
    },
}

/// What a core's phase decided at a poll
pub(crate) enum PollOutcome {
    /// write the next frame of the transmission the core holds
    Transmit(Frame),
    /// write the link-layer reply that a frame read so far owes
    Reply([u8; LINK_HEADER_LENGTH]),
    /// hand over the input the receive side holds
    Input,
    /// a malformed frame ends the session
    Close(LinkFault),
    /// read until the deadline, if there is one: the receive side has processed every frame read
    /// so far, and is ready for a read
    Wait(Option<MonotonicTime>),
}

impl PollOutcome {
    /// What the frames `stack` has read so far give a phase that takes input, before any of its
    /// timers runs: the link-layer reply one owes, the input they complete, or the fault that
    /// ends the session. Nothing once none remain, which leaves `stack` ready for a read
    pub(crate) fn received(stack: &mut Stack) -> Option<Self> {
        let level = stack.level();
        match stack.receiver().step_logged(level) {
            ReceiveStep::Reply(reply) => Some(Self::Reply(reply)),
            ReceiveStep::Input => Some(Self::Input),
            ReceiveStep::Close(fault) => Some(Self::Close(fault)),
            ReceiveStep::Read => None,
        }
    }
}

/// Poll `core` at `now`.
///
/// A link-layer reply left owed goes first, before anything runs. Then the core's phase runs: one
/// that takes input has the receive side process the frames read so far, which may owe a reply,
/// complete an input or end the session, before it runs its timers, and one with a transmission
/// staged offers its next frame.
pub(crate) fn poll<C: Core>(core: &mut C, now: Now) -> Action<'_, C> {
    core.enter(now);
    if let Some(reply) = core.stack().reply() {
        return Action::reply(core, reply);
    }
    match core.run() {
        PollOutcome::Transmit(frame) => Action::Transmit {
            tx: Transmit {
                core,
                offer: Offer::Frame(frame),
            },
            deadline: None,
        },
        PollOutcome::Reply(reply) => Action::reply(core, reply),
        PollOutcome::Input => Action::Input { input: Input(core) },
        PollOutcome::Close(fault) => Action::Close { fault },
        PollOutcome::Wait(deadline) => Action::Wait {
            read: Read(core),
            deadline,
        },
    }
}

impl<'a, C: Core> Action<'a, C> {
    /// Write the link-layer `reply` that `core` owes, before the wait it's in ends: a reply that
    /// stalls holds up whatever that wait would have ended for
    fn reply(core: &'a mut C, reply: [u8; LINK_HEADER_LENGTH]) -> Self {
        let deadline = core.deadline();
        Self::Transmit {
            tx: Transmit {
                core,
                offer: Offer::Reply(reply),
            },
            deadline,
        }
    }
}

/// Borrow token for the next bytes to write: a link-layer reply, or the next frame of a
/// transmission.
///
/// Holding it borrows the core, statically preventing input or another `poll` while a write is
/// underway. Call [`Self::written`] once the write completes. Dropping it without calling
/// [`Self::written`] changes nothing, so the next `poll` offers the same bytes again, with one
/// exception: removing the master's association a transmission is for drops it, so the next poll
/// offers what comes next instead. Finish writing bytes already partly written, or end the
/// stream, before removing their association.
#[must_use]
pub struct Transmit<'a, C> {
    core: &'a mut C,
    offer: Offer,
}

impl<'a, C: Core> Transmit<'a, C> {
    /// The next bytes to write, and where to: the same on every call until [`Self::written`]. A
    /// link-layer reply goes to where the frame it answers came from.
    pub fn chunk(&self) -> Chunk<'_> {
        self.core.stack().bytes(&self.offer)
    }

    /// All of the bytes were written at `now`: the token for the next frame of the same
    /// transmission, or `None` after its last frame, when the core commits it, and after a
    /// link-layer reply, which starts no timer. An I/O loop that goes back to `poll` after each
    /// write can drop the token, which changes nothing: the next poll offers the same bytes.
    pub fn written(self, now: Now) -> Option<Self> {
        match poll(commit(self, now)?, now) {
            Action::Transmit { tx, .. } => Some(tx),
            // unreachable: a core returned by `commit` has frames of the transmission left, which
            // its next poll offers before anything else
            Action::Input { .. } | Action::Wait { .. } | Action::Close { .. } => None,
        }
    }
}

impl<C> Transmit<'_, C> {
    /// The core, for tests to look at while it's borrowed
    #[cfg(test)]
    pub(crate) fn core(&self) -> &C {
        self.core
    }
}

/// All of the bytes `tx` offers were written at `now`: a link-layer reply is no longer owed, and
/// after the last frame of a transmission, the core commits it.
///
/// Returns the core while the transmission has frames left, so the caller can poll it for the
/// next.
pub(crate) fn commit<C: CoreOps>(tx: Transmit<'_, C>, now: Now) -> Option<&'_ mut C> {
    let Transmit { core, offer } = tx;
    match offer {
        Offer::Reply(_) => {
            core.parts().0.receiver().reply_written();
            None
        }
        Offer::Frame(_) => core.frame_written(now).then_some(core),
    }
}

/// Borrow token for a fragment or link-layer message that is ready for the core. Each core
/// handles its own.
///
/// Dropping it leaves the input ready: the next `poll` hands it over again, before any timer
/// runs.
#[must_use]
pub struct Input<'a, C>(&'a mut C);

impl<'a, C> Input<'a, C> {
    /// The core, to handle the input
    pub(crate) fn into_core(self) -> &'a mut C {
        self.0
    }
}

/// Borrow token for a read
///
/// Dropping it loses nothing: the bytes read so far stay buffered.
#[must_use]
pub struct Read<'a, C>(&'a mut C);

impl<C: Core> Read<'_, C> {
    /// The space to read into
    pub fn space(&mut self) -> &mut [u8] {
        self.0.parts().0.receiver().space()
    }

    /// `count` bytes from `source` were read into [`Self::space`], which the next `poll`
    /// processes. Reading nothing changes nothing, and a count larger than the space is logged and
    /// ignored, which correct I/O code can't cause, so it doesn't end the session.
    pub fn received(self, count: usize, source: PhysAddr) {
        let (stack, span) = self.0.parts();
        if let Err(err) = stack.receiver().received(count, source) {
            span.in_scope(|| tracing::error!("ignoring a read of {count} bytes: {err}"));
        }
    }
}

impl<C: Core> core::fmt::Debug for Action<'_, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Transmit { deadline, .. } => f
                .debug_struct("Transmit")
                .field("deadline", deadline)
                .finish_non_exhaustive(),
            Self::Input { .. } => f.write_str("Input"),
            Self::Wait { deadline, .. } => f
                .debug_struct("Wait")
                .field("deadline", deadline)
                .finish_non_exhaustive(),
            Self::Close { fault } => f.debug_struct("Close").field("fault", fault).finish(),
        }
    }
}

impl<C> core::fmt::Debug for Transmit<'_, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Transmit").finish_non_exhaustive()
    }
}

impl<C> core::fmt::Debug for Input<'_, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Input").finish_non_exhaustive()
    }
}

impl<C> core::fmt::Debug for Read<'_, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Read").finish_non_exhaustive()
    }
}
