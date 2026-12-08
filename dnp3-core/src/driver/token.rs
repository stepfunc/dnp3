// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The tokens that pass I/O between a master or outstation and your code, the same for both: what
//! `poll` returns, the next bytes of a transmission to write, the receive side, and the input it
//! yields
//!
//! Each token borrows the core, so nothing else reaches it while a write or a read is underway.
//! What differs between cores is behind [`CoreOps`], which stays private: your I/O code reaches a
//! core only through the tokens' operations, each of which takes the token that allows it. Each
//! core handles its own [`Input`].

use tracing::Span;

use crate::driver::PhysAddr;
use crate::link::constant::LINK_HEADER_LENGTH;
use crate::link::error::LinkFault;
use crate::transport::reader::{self, Offer, Stack};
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

    /// Run timers and staged output at `now`: what to write, or the receive side to run until a
    /// deadline
    fn poll(&mut self, now: Now) -> Output<'_, Self>
    where
        Self: Core;
}

/// A DNP3 master or outstation, borrowed by the I/O tokens
///
/// In [`Output<'_, C>`](Output) and the other tokens, `C` is the
/// [`Master`](crate::master::Master) or [`Outstation`](crate::outstation::Outstation) whose session
/// you polled. Each of the tokens' operations takes the token that allows it, so your I/O code
/// performs them only in the order the core hands out the tokens. The trait is sealed: only this
/// crate's two cores implement it. Use it as the bound of I/O helpers shared by both.
#[expect(
    private_bounds,
    reason = "the private supertrait seals Core and gives the tokens the raw I/O operations"
)]
pub trait Core: CoreOps {
    /// What [`Output::Repoll`] carries. A master uses `()`: it reaches boundaries in its work
    /// with nothing to send or wait for. An outstation uses `!`, since it always sends or waits,
    /// so its I/O loop matches [`Output`] with only [`Output::Transmit`] and [`Output::Wait`].
    type Boundary;
}

/// What a core's `poll` returns: write bytes, run the receive side, or poll again
#[must_use]
pub enum Output<'a, C: Core> {
    /// Write the bytes `tx` offers, then call [`Transmit::written`] once the write completes:
    /// the next frame of what the core initiates, or a link-layer reply left owed when its
    /// [`Reply`] was dropped unwritten.
    #[non_exhaustive]
    Transmit {
        /// the bytes to write
        tx: Transmit<'a, C>,
    },
    /// Nothing to transmit now: run the receive side until it has input, the deadline passes if
    /// there is one, or something outside the core needs it
    #[non_exhaustive]
    Wait {
        /// the receive token
        receive: Receive<'a, C>,
        /// when to poll again if nothing else happens first
        deadline: Option<MonotonicTime>,
    },
    /// Nothing to transmit or wait for: poll again
    #[non_exhaustive]
    Repoll {
        /// what the core says about the boundary it reached
        boundary: C::Boundary,
    },
}

/// What a core decided at a poll, before [`Output::new`] binds it to the core
pub(crate) enum PollOutcome<B> {
    /// write the bytes the core's stack offers: its link-layer reply, or the next frame of the
    /// transmission the core holds
    Transmit(Offer),
    /// run the receive side, until the deadline if there is one
    Wait(Option<MonotonicTime>),
    /// poll again, at a boundary the core reached
    Repoll(B),
}

impl<'a, C: Core> Output<'a, C> {
    /// The tokens for what `core` decided at a poll
    pub(crate) fn new(core: &'a mut C, outcome: PollOutcome<C::Boundary>) -> Self {
        match outcome {
            PollOutcome::Transmit(offer) => Self::Transmit {
                tx: Transmit { core, offer },
            },
            PollOutcome::Wait(deadline) => Self::Wait {
                receive: Receive(Input(core)),
                deadline,
            },
            PollOutcome::Repoll(boundary) => Self::Repoll { boundary },
        }
    }
}

/// Borrow token for the next bytes of a transmission to write.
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
    /// The next bytes to write, and where to: the same on every call until [`Self::written`]
    pub fn chunk(&self) -> Chunk<'_> {
        self.core.stack().bytes(&self.offer)
    }

    /// All of the bytes were written at `now`: the token for the transmission's next bytes, or
    /// `None` once it has no more, after the last bytes of a transmission, when the core commits
    /// it. An I/O loop that goes back to `poll` after each write can drop the token, which
    /// changes nothing: the next poll offers the same bytes.
    pub fn written(self, now: Now) -> Option<Self> {
        match commit(self, now)?.poll(now) {
            Output::Transmit { tx } => Some(tx),
            // unreachable: a core returned by `commit` has bytes of the transmission left, which
            // its next poll offers before anything else
            Output::Wait { .. } | Output::Repoll { .. } => None,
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

/// All of the bytes `tx` offers were written at `now`. After the last bytes of a transmission, the
/// core commits it.
///
/// Returns the core while the transmission has bytes left, so the caller can poll it for the next:
/// after a link-layer reply, the transmission it went ahead of.
pub(crate) fn commit<C: CoreOps>(tx: Transmit<'_, C>, now: Now) -> Option<&'_ mut C> {
    let Transmit { core, offer } = tx;
    match offer {
        Offer::Reply(_) => {
            core.parts().0.reply_written();
            Some(core)
        }
        Offer::Frame { .. } => core.frame_written(now).then_some(core),
    }
}

/// Borrow token for a fragment or link-layer message that is ready for the core, which the receive
/// side's tokens wrap until it's ready. Each core handles its own.
#[must_use]
pub struct Input<'a, C>(&'a mut C);

impl<'a, C> Input<'a, C> {
    /// The core, to handle the input
    pub(crate) fn into_core(self) -> &'a mut C {
        self.0
    }
}

/// Borrow token for the receive side: the I/O loop steps it until it has input for the core.
///
/// Dropping it, or any token a step returns, loses nothing: a link-layer reply keeps its place,
/// ready input stays ready, and the bytes read so far stay buffered.
#[must_use]
pub struct Receive<'a, C>(Input<'a, C>);

impl<'a, C: Core> Receive<'a, C> {
    /// What the receive side does next: write a link-layer reply, then hand over input that is
    /// ready, then process the frames read so far, which may need a reply or complete an input, and
    /// read once none remain.
    pub fn step(self) -> ReceiveStep<'a, C> {
        let Receive(Input(core)) = self;
        let (stack, span) = core.parts();
        let level = stack.level();
        match span.in_scope(|| stack.receiver().step_logged(level)) {
            reader::ReceiveStep::Reply(frame) => ReceiveStep::Reply {
                reply: Reply { core, frame },
            },
            reader::ReceiveStep::Input => ReceiveStep::Input { input: Input(core) },
            reader::ReceiveStep::Read => ReceiveStep::Read { read: Read(core) },
            reader::ReceiveStep::Close(fault) => ReceiveStep::Close { fault },
        }
    }
}

/// What [`Receive::step`] says the receive side does next
#[must_use]
pub enum ReceiveStep<'a, C> {
    /// write a link-layer reply
    #[non_exhaustive]
    Reply {
        /// the reply to write
        reply: Reply<'a, C>,
    },
    /// read more bytes
    #[non_exhaustive]
    Read {
        /// the read to make
        read: Read<'a, C>,
    },
    /// a fragment or link-layer message is ready for the core
    #[non_exhaustive]
    Input {
        /// the input for the core
        input: Input<'a, C>,
    },
    /// a malformed frame ends the session
    #[non_exhaustive]
    Close {
        /// what was wrong with the frame
        fault: LinkFault,
    },
}

/// Borrow token for a link-layer reply to write: what the core's link layer owes in answer to a
/// frame just read, such as an ACK, which goes on the wire before anything the core initiates and
/// before the input the frame carried
///
/// Call [`Self::written`] once the write completes, which continues the receive side. Dropping it
/// unwritten leaves the reply owed: the next `poll` offers it as an [`Output::Transmit`] first.
#[must_use]
pub struct Reply<'a, C> {
    core: &'a mut C,
    frame: [u8; LINK_HEADER_LENGTH],
}

impl<'a, C: Core> Reply<'a, C> {
    /// The reply, and where it goes: where the bytes it answers came from, the same on every call
    /// until [`Self::written`]
    pub fn chunk(&self) -> Chunk<'_> {
        Chunk {
            bytes: &self.frame,
            destination: self.core.stack().source(),
        }
    }

    /// The whole reply was written
    pub fn written(self) -> Receive<'a, C> {
        let Reply { core, .. } = self;
        core.parts().0.reply_written();
        Receive(Input(core))
    }
}

/// Borrow token for a read
#[must_use]
pub struct Read<'a, C>(&'a mut C);

impl<'a, C: Core> Read<'a, C> {
    /// The space to read into
    pub fn space(&mut self) -> &mut [u8] {
        self.0.parts().0.receiver().space()
    }

    /// `count` bytes from `source` were read into [`Self::space`]. Reading nothing changes nothing,
    /// and a count larger than the space is logged and ignored, which correct I/O code can't cause,
    /// so it doesn't end the session.
    pub fn received(self, count: usize, source: PhysAddr) -> Receive<'a, C> {
        let Read(core) = self;
        let (stack, span) = core.parts();
        if let Err(err) = stack.receiver().received(count, source) {
            span.in_scope(|| tracing::error!("ignoring a read of {count} bytes: {err}"));
        }
        Receive(Input(core))
    }
}

impl<C: Core> core::fmt::Debug for Output<'_, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Transmit { .. } => f.write_str("Transmit"),
            Self::Wait { deadline, .. } => f
                .debug_struct("Wait")
                .field("deadline", deadline)
                .finish_non_exhaustive(),
            Self::Repoll { .. } => f.write_str("Repoll"),
        }
    }
}

impl<C> core::fmt::Debug for ReceiveStep<'_, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Reply { .. } => f.write_str("Reply"),
            Self::Read { .. } => f.write_str("Read"),
            Self::Input { .. } => f.write_str("Input"),
            Self::Close { fault } => f.debug_struct("Close").field("fault", fault).finish(),
        }
    }
}

impl<C> core::fmt::Debug for Transmit<'_, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Transmit").finish_non_exhaustive()
    }
}

impl<C> core::fmt::Debug for Receive<'_, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Receive").finish_non_exhaustive()
    }
}

impl<C> core::fmt::Debug for Input<'_, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Input").finish_non_exhaustive()
    }
}

impl<C> core::fmt::Debug for Reply<'_, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Reply").finish_non_exhaustive()
    }
}

impl<C> core::fmt::Debug for Read<'_, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Read").finish_non_exhaustive()
    }
}
