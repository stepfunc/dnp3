// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The tokens a driver drives a core with, the same for every core: what a core's `poll` returns,
//! the next bytes of a transmission to write, the read arm, and the input it yields
//!
//! Each token borrows the core, so nothing else reaches it while a write or a read is underway.
//! What differs between cores is behind [`Core`], which stays private: a driver reaches a core
//! only through the operations of [`Role`], each of which takes the token that allows it. Each
//! core handles its own [`Input`].

use tracing::Span;

use crate::link::constant::LINK_HEADER_LENGTH;
use crate::link::error::LinkFault;
use crate::phys::PhysAddr;
use crate::transport::real::reader::{Offer, ReceiveStep, Stack};
use crate::transport::real::writer::Chunk;
use crate::util::clock::{MonotonicTime, Now};

/// What the tokens need from a core
pub(crate) trait Core: Sized {
    /// What [`Output::Repoll`] carries: `()` for a core whose work has boundaries with nothing to
    /// send or wait for, or an uninhabited type for one that always sends or waits
    type Boundary;

    /// The core's stack
    fn stack(&self) -> &Stack;

    /// The core's stack, and the span the read arm logs in
    fn parts(&mut self) -> (&mut Stack, &Span);

    /// Whether the core processes what is read. Bytes read while it doesn't are discarded unparsed
    fn online(&self) -> bool {
        true
    }

    /// The frame the last poll offered was written at `now`. Returns true while the transmission
    /// has frames left; after its last frame, commits it.
    fn frame_written(&mut self, now: Now) -> bool;

    /// Drive the core at `now`: what to write, or the read arm to run until a deadline
    fn poll(&mut self, now: Now) -> Output<'_, Self>;
}

/// A core a driver drives with the tokens of this module: an outstation or a master
///
/// Each operation takes the token that allows it, so a driver performs them only in the order the
/// core hands out the tokens. The tokens' own methods call these, and are the ones to use. The
/// trait is sealed: only this crate's cores implement it.
pub trait Role: sealed::Sealed + Sized {
    /// What [`Output::Repoll`] carries: `()` for a core whose work has boundaries with nothing to
    /// send or wait for, or an uninhabited type for one that always sends or waits
    type Boundary;

    /// See [`Transmit::bytes`]
    fn bytes<'b>(tx: &'b Transmit<'_, Self>) -> Chunk<'b>;

    /// See [`Transmit::written`]
    fn written(tx: Transmit<'_, Self>, now: Now);

    /// See [`Transmit::next`]
    fn next(tx: Transmit<'_, Self>, now: Now) -> Option<Transmit<'_, Self>>;

    /// See [`Wait::step`]
    fn step(read: Wait<'_, Self>) -> ReadStep<'_, Self>;

    /// See [`Reply::chunk`]
    fn chunk<'b>(reply: &'b mut Reply<'_, Self>) -> Chunk<'b>;

    /// See [`Reply::written`]
    fn reply_written(reply: Reply<'_, Self>) -> Wait<'_, Self>;

    /// See [`Read::space`]
    fn space<'b>(read: &'b mut Read<'_, Self>) -> &'b mut [u8];

    /// See [`Read::received`]
    fn received(read: Read<'_, Self>, count: usize, source: PhysAddr) -> Wait<'_, Self>;
}

mod sealed {
    use super::Core;

    /// Only the crate's cores are roles: a driver can't pass a type of its own where the tokens
    /// expect one
    #[expect(
        unnameable_types,
        reason = "sealing Role takes a public trait that can't be named outside the crate"
    )]
    pub trait Sealed {}

    impl<C: Core> Sealed for C {}
}

impl<C: Core<Boundary = B>, B> Role for C {
    type Boundary = B;

    fn bytes<'b>(tx: &'b Transmit<'_, Self>) -> Chunk<'b> {
        tx.core.stack().bytes(&tx.offer)
    }

    fn written(tx: Transmit<'_, Self>, now: Now) {
        commit(tx, now);
    }

    fn next(tx: Transmit<'_, Self>, now: Now) -> Option<Transmit<'_, Self>> {
        match commit(tx, now)?.poll(now) {
            Output::Transmit { tx } => Some(tx),
            // unreachable: a core returned by `commit` has bytes of the transmission left, which
            // its next poll offers before anything else
            Output::Wait { .. } | Output::Repoll { .. } => None,
        }
    }

    fn step(read: Wait<'_, Self>) -> ReadStep<'_, Self> {
        let Wait(Input(core)) = read;
        let online = core.online();
        let (stack, span) = core.parts();
        let level = stack.level();
        let step = if online {
            span.in_scope(|| stack.receiver().step_logged(level))
        } else {
            stack.receiver().prepare_read()
        };
        match step {
            ReceiveStep::Reply(frame) => ReadStep::Reply {
                reply: Reply { core, frame },
            },
            ReceiveStep::Input => ReadStep::Input { input: Input(core) },
            ReceiveStep::Read => ReadStep::Read { read: Read(core) },
            ReceiveStep::Close(fault) => ReadStep::Close { fault },
        }
    }

    fn chunk<'b>(reply: &'b mut Reply<'_, Self>) -> Chunk<'b> {
        Chunk {
            bytes: &reply.frame,
            destination: reply.core.parts().0.receiver().source(),
        }
    }

    fn reply_written(reply: Reply<'_, Self>) -> Wait<'_, Self> {
        let Reply { core, .. } = reply;
        core.parts().0.reply_written();
        Wait(Input(core))
    }

    fn space<'b>(read: &'b mut Read<'_, Self>) -> &'b mut [u8] {
        read.0.parts().0.receiver().space()
    }

    fn received(read: Read<'_, Self>, count: usize, source: PhysAddr) -> Wait<'_, Self> {
        let Read(core) = read;
        if core.online() {
            let (stack, span) = core.parts();
            if let Err(err) = stack.receiver().received(count, source) {
                span.in_scope(|| tracing::error!("ignoring a read of {count} bytes: {err}"));
            }
        }
        Wait(Input(core))
    }
}

/// What a core's `poll` returns: write bytes, run the read arm, or poll again
#[must_use]
pub enum Output<'a, C: Role> {
    /// Write the bytes `tx` offers, then call [`Transmit::written`] once the write completes.
    #[non_exhaustive]
    Transmit {
        /// the bytes to write
        tx: Transmit<'a, C>,
    },
    /// Nothing to transmit now: run the read arm until it has input, the deadline passes if there
    /// is one, or something outside the core needs it
    #[non_exhaustive]
    Wait {
        /// the read arm
        read: Wait<'a, C>,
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

impl<'a, C: Role> Output<'a, C> {
    /// Run the read arm of `core`, until `deadline` if there is one
    pub(crate) fn wait(core: &'a mut C, deadline: Option<MonotonicTime>) -> Self {
        Self::Wait {
            read: Wait(Input(core)),
            deadline,
        }
    }

    /// Write the bytes `offer` offers from `core`'s stack
    pub(crate) fn transmit(core: &'a mut C, offer: Offer) -> Self {
        Self::Transmit {
            tx: Transmit { core, offer },
        }
    }
}

/// Borrow token for the next bytes of a transmission to write.
///
/// Holding it borrows the core, statically preventing input or another `poll` while a write is
/// underway. Call [`Self::written`] once the write completes. Dropping it without calling
/// [`Self::written`] changes nothing, so the next `poll` offers the same bytes again.
#[must_use]
pub struct Transmit<'a, C> {
    core: &'a mut C,
    offer: Offer,
}

impl<'a, C: Role> Transmit<'a, C> {
    /// The next bytes to write, and where to: the same on every call until [`Self::written`]
    pub fn bytes(&self) -> Chunk<'_> {
        C::bytes(self)
    }

    /// All of the bytes were written at `now`. After the last bytes of a transmission, the core
    /// commits it.
    pub fn written(self, now: Now) {
        C::written(self, now)
    }

    /// All of the bytes were written at `now`: the token for the transmission's next bytes, or
    /// `None` once it has no more
    pub fn next(self, now: Now) -> Option<Self> {
        C::next(self, now)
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
pub(crate) fn commit<C: Core>(tx: Transmit<'_, C>, now: Now) -> Option<&'_ mut C> {
    let Transmit { core, offer } = tx;
    match offer {
        Offer::Reply(_) => {
            core.parts().0.reply_written();
            Some(core)
        }
        Offer::Frame { .. } => core.frame_written(now).then_some(core),
    }
}

/// Borrow token for a fragment or link-layer message that is ready for the core, which the read
/// arm's tokens wrap until it's ready. Each core handles its own.
#[must_use]
pub struct Input<'a, C>(&'a mut C);

impl<'a, C> Input<'a, C> {
    /// The core, to handle the input
    pub(crate) fn into_core(self) -> &'a mut C {
        self.0
    }
}

/// Borrow token for the read arm: the driver steps it until it has input for the core.
///
/// Dropping it, or any token a step returns, loses nothing: a link-layer reply keeps its place,
/// ready input stays ready, and the bytes read so far stay buffered.
#[must_use]
pub struct Wait<'a, C>(Input<'a, C>);

impl<'a, C: Role> Wait<'a, C> {
    /// What the read arm does next: write a link-layer reply, then hand over input that is ready,
    /// then process the frames read so far, which may need a reply or complete an input, and read
    /// once none remain. While the core doesn't process input, it only reads.
    pub fn step(self) -> ReadStep<'a, C> {
        C::step(self)
    }
}

/// What [`Wait::step`] says the read arm does next
#[must_use]
pub enum ReadStep<'a, C> {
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

/// Borrow token for a link-layer reply to write
#[must_use]
pub struct Reply<'a, C> {
    core: &'a mut C,
    frame: [u8; LINK_HEADER_LENGTH],
}

impl<'a, C: Role> Reply<'a, C> {
    /// The reply, and where it goes: where the bytes it answers came from, the same on every call
    /// until [`Self::written`]
    pub fn chunk(&mut self) -> Chunk<'_> {
        C::chunk(self)
    }

    /// The whole reply was written
    pub fn written(self) -> Wait<'a, C> {
        C::reply_written(self)
    }
}

/// Borrow token for a read
#[must_use]
pub struct Read<'a, C>(&'a mut C);

impl<'a, C: Role> Read<'a, C> {
    /// The space to read into
    pub fn space(&mut self) -> &mut [u8] {
        C::space(self)
    }

    /// `count` bytes from `source` were read into [`Self::space`]. Reading nothing changes nothing,
    /// and a count larger than the space is logged and ignored, which a driver can't cause, so it
    /// doesn't end the session. While the core doesn't process input, the bytes are discarded,
    /// changing neither what the stack received nor where it came from.
    pub fn received(self, count: usize, source: PhysAddr) -> Wait<'a, C> {
        C::received(self, count, source)
    }
}

impl<C: Role> core::fmt::Debug for Output<'_, C> {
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

impl<C> core::fmt::Debug for ReadStep<'_, C> {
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

impl<C> core::fmt::Debug for Wait<'_, C> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Wait").finish_non_exhaustive()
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
