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

use crate::driver::PhysAddr;
use crate::fmt::Span;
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

    /// The core is entered at `now`, by a poll or by the write of a link-layer reply: take the
    /// time, and start nothing. A poll that only offers a reply goes no further, and still counts
    /// as the core's last entry, as the reply's write does.
    fn enter(&mut self, now: Now);

    /// Run the core's phase at the time it was entered at. A phase that takes input first has
    /// the receive side process the frames read so far, and returns what they give it; only then
    /// does it run its timers and staged output. No link-layer reply is owed when this is called.
    fn run(&mut self) -> PollOutcome;
}

/// A DNP3 master or outstation, borrowed by the I/O tokens
///
/// `C` in [`Action<'_, C>`](Action) and the other tokens is the
/// [`Master`](crate::master::Master) or [`Outstation`](crate::outstation::Outstation) whose session
/// you polled. The trait is sealed. Use it as the bound of I/O helpers shared by both roles.
#[expect(
    private_bounds,
    reason = "the private supertrait seals Core and gives the tokens the raw I/O operations"
)]
pub trait Core: CoreOps {}

/// What a core's `poll` returns: the one thing for your I/O code to do before it polls again
#[must_use]
pub enum Action<'a, C: Core> {
    /// Write the bytes `tx` offers, then call [`Transmit::written`].
    ///
    /// Race the write only against a request to stop, and end the connection after a write cut
    /// short.
    #[non_exhaustive]
    Transmit {
        /// the bytes to write
        tx: Transmit<'a, C>,
    },
    /// A fragment or link-layer message is ready: run the future its `handle` returns to
    /// completion, and never race it.
    #[non_exhaustive]
    Input {
        /// the input for the core
        input: Input<'a, C>,
    },
    /// Nothing to write or handle now: read into the space `read` lends until bytes arrive, the
    /// deadline passes, or your application needs the core, and call [`Read::received`] with
    /// what was read.
    ///
    /// This is the one action to race freely. Dropping the read loses nothing.
    #[non_exhaustive]
    Wait {
        /// the read to make
        read: Read<'a, C>,
        /// when to poll again if nothing else happens first. If it's due already, poll again at
        /// once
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
/// The core takes the time, and a link-layer reply left owed goes first. Otherwise the core's
/// phase runs: one that takes input has the receive side process the frames read so far, which
/// may owe a reply, complete an input or end the session, before it runs its timers, and one
/// with a transmission staged offers its next frame.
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
    /// Write the link-layer `reply` that `core` owes
    fn reply(core: &'a mut C, reply: [u8; LINK_HEADER_LENGTH]) -> Self {
        Self::Transmit {
            tx: Transmit {
                core,
                offer: Offer::Reply(reply),
            },
        }
    }
}

/// Borrow token for the next bytes to write
///
/// Call [`Self::written`] once the write completes. Dropping the token changes nothing: the next
/// `poll` offers the same bytes. The exception is removing the master association they are for,
/// so finish a partly written frame, or end the connection, before removing its association.
#[must_use]
pub struct Transmit<'a, C> {
    core: &'a mut C,
    offer: Offer,
}

impl<'a, C: Core> Transmit<'a, C> {
    /// The next bytes to write, and where to: the same on every call until [`Self::written`]
    pub fn chunk(&self) -> Chunk<'_> {
        self.core.stack().bytes(&self.offer)
    }

    /// All of the bytes were written at `now`. Returns the token for the next frame of the same
    /// transmission, or `None` if there is none. Dropping the returned token and polling is
    /// fine: the next poll offers the same frame.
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

/// All of the bytes `tx` offers were written at `now`: a link-layer reply is no longer owed, which
/// the core takes the time of, and after the last frame of a transmission, the core commits it.
///
/// Returns the core while the transmission has frames left, so the caller can poll it for the
/// next.
pub(crate) fn commit<C: CoreOps>(tx: Transmit<'_, C>, now: Now) -> Option<&'_ mut C> {
    let Transmit { core, offer } = tx;
    match offer {
        Offer::Reply(_) => {
            core.enter(now);
            core.parts().0.receiver().reply_written();
            None
        }
        Offer::Frame(_) => core.frame_written(now).then_some(core),
    }
}

/// Borrow token for a fragment or link-layer message that is ready for the core
///
/// Dropping it leaves the input ready: the next `poll` hands it over again.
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

    /// `count` bytes from `source` were read into [`Self::space`]; the next `poll` processes
    /// them. `source` is [`PhysAddr::NONE`] except on an unconnected UDP socket.
    pub fn received(self, count: usize, source: PhysAddr) {
        let (stack, span) = self.0.parts();
        if let Err(err) = stack.receiver().received(count, source) {
            span.in_scope(|| error!("ignoring a read of {count} bytes: {err}"));
        }
    }
}

impl<C: Core> core::fmt::Debug for Action<'_, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Transmit { .. } => f.write_str("Transmit"),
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
