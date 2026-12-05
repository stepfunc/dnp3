// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The tokens a driver drives a core with, the same for every core: what [`Core::poll`] returns,
//! the next bytes of a transmission to write, the read arm, and the input it yields
//!
//! Each token borrows the core, so nothing else reaches it while a write or a read is underway.
//! What differs between cores is behind [`Core`], and each core handles its own [`Input`].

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

/// What [`Core::poll`] returns
#[must_use]
pub(crate) enum Output<'a, C: Core> {
    /// Write these bytes, then call [`Transmit::written`] once the write completes.
    Transmit(Transmit<'a, C>),
    /// Nothing to transmit now: run the read arm until it has input, the deadline passes if there
    /// is one, or something outside the core needs it
    Wait {
        read: Wait<'a, C>,
        deadline: Option<MonotonicTime>,
    },
    /// Nothing to transmit or wait for: poll again
    Repoll(C::Boundary),
}

impl<'a, C: Core> Output<'a, C> {
    /// Run the read arm of `core`, until `deadline` if there is one
    pub(crate) fn wait(core: &'a mut C, deadline: Option<MonotonicTime>) -> Self {
        Self::Wait {
            read: Wait(Input(core)),
            deadline,
        }
    }

    /// Write the bytes `offer` offers from `core`'s stack
    pub(crate) fn transmit(core: &'a mut C, offer: Offer) -> Self {
        Self::Transmit(Transmit { core, offer })
    }
}

/// Borrow token for the next bytes of a transmission to write.
///
/// Holding it borrows the core, statically preventing input or another `poll` while a write is
/// underway. Call [`Self::written`] once the write completes. Dropping it without calling
/// [`Self::written`] changes nothing, so the next `poll` offers the same bytes again.
#[must_use]
pub(crate) struct Transmit<'a, C> {
    core: &'a mut C,
    offer: Offer,
}

impl<'a, C: Core> Transmit<'a, C> {
    /// The next bytes to write, and where to: the same on every call until [`Self::written`]
    pub(crate) fn bytes(&self) -> Chunk<'_> {
        self.core.stack().bytes(&self.offer)
    }

    /// All of the bytes were written at `now`. After the last bytes of a transmission, the core
    /// commits it.
    ///
    /// Returns the core while the transmission has bytes left, so the caller can poll it for the
    /// next: after a link-layer reply, the transmission it went ahead of.
    pub(crate) fn written(self, now: Now) -> Option<&'a mut C> {
        let Self { core, offer } = self;
        match offer {
            Offer::Reply(_) => {
                core.parts().0.reply_written();
                Some(core)
            }
            Offer::Frame { .. } => core.frame_written(now).then_some(core),
        }
    }

    /// All of the bytes were written at `now`: the token for the transmission's next bytes, or
    /// `None` once it has no more
    pub(crate) fn next(self, now: Now) -> Option<Self> {
        match self.written(now)?.poll(now) {
            Output::Transmit(next) => Some(next),
            // unreachable: a core returned by `written` has bytes of the transmission left, which
            // its next poll offers before anything else
            Output::Wait { .. } | Output::Repoll(_) => None,
        }
    }

    /// The core, for tests to look at while it's borrowed
    #[cfg(test)]
    pub(crate) fn core(&self) -> &C {
        self.core
    }
}

/// Borrow token for a fragment or link-layer message that is ready for the core, which the read
/// arm's tokens wrap until it's ready. Each core handles its own.
#[must_use]
pub(crate) struct Input<'a, C>(&'a mut C);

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
pub(crate) struct Wait<'a, C>(Input<'a, C>);

impl<'a, C: Core> Wait<'a, C> {
    /// What the read arm does next: write a link-layer reply, then hand over input that is ready,
    /// then process the frames read so far, which may need a reply or complete an input, and read
    /// once none remain. While the core doesn't process input, it only reads.
    pub(crate) fn step(self) -> ReadStep<'a, C> {
        let Self(Input(core)) = self;
        let online = core.online();
        let (stack, span) = core.parts();
        let level = stack.level();
        let step = if online {
            span.in_scope(|| stack.receiver().step_logged(level))
        } else {
            stack.receiver().prepare_read()
        };
        match step {
            ReceiveStep::Reply(frame) => ReadStep::Reply(Reply { core, frame }),
            ReceiveStep::Input => ReadStep::Input(Input(core)),
            ReceiveStep::Read => ReadStep::Read(Read(core)),
            ReceiveStep::Close(fault) => ReadStep::Close(fault),
        }
    }
}

/// What [`Wait::step`] says the read arm does next
#[must_use]
pub(crate) enum ReadStep<'a, C> {
    /// write a link-layer reply
    Reply(Reply<'a, C>),
    /// read more bytes
    Read(Read<'a, C>),
    /// a fragment or link-layer message is ready for the core
    Input(Input<'a, C>),
    /// a malformed frame ends the session
    Close(LinkFault),
}

/// Borrow token for a link-layer reply to write
#[must_use]
pub(crate) struct Reply<'a, C> {
    core: &'a mut C,
    frame: [u8; LINK_HEADER_LENGTH],
}

impl<'a, C: Core> Reply<'a, C> {
    /// The reply, and where it goes: where the bytes it answers came from, the same on every call
    /// until [`Self::written`]
    pub(crate) fn chunk(&mut self) -> Chunk<'_> {
        Chunk {
            bytes: &self.frame,
            destination: self.core.parts().0.receiver().source(),
        }
    }

    /// The whole reply was written
    pub(crate) fn written(self) -> Wait<'a, C> {
        let Self { core, .. } = self;
        core.parts().0.reply_written();
        Wait(Input(core))
    }
}

/// Borrow token for a read
#[must_use]
pub(crate) struct Read<'a, C>(&'a mut C);

impl<'a, C: Core> Read<'a, C> {
    /// The space to read into
    pub(crate) fn space(&mut self) -> &mut [u8] {
        self.0.parts().0.receiver().space()
    }

    /// `count` bytes from `source` were read into [`Self::space`]. Reading nothing changes nothing,
    /// and a count larger than the space is logged and ignored, which a driver can't cause, so it
    /// doesn't end the session. While the core doesn't process input, the bytes are discarded,
    /// changing neither what the stack received nor where it came from.
    pub(crate) fn received(self, count: usize, source: PhysAddr) -> Wait<'a, C> {
        let Self(core) = self;
        if core.online() {
            let (stack, span) = core.parts();
            if let Err(err) = stack.receiver().received(count, source) {
                span.in_scope(|| tracing::error!("ignoring a read of {count} bytes: {err}"));
            }
        }
        Wait(Input(core))
    }
}
