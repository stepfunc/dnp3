// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::num::NonZeroU16;

use super::context::SessionContext;
use super::phase::{Phase, PollOutcome};
use super::response::Slots;
#[cfg(test)]
use super::state::ConfirmWaitInfo;
use crate::decode::CoreDecodeLevel;
use crate::link::error::LinkFault;
use crate::link::{EndpointAddress, LinkConfig, LinkRole};
use crate::outstation::config::OutstationConfig;
#[cfg(test)]
use crate::outstation::database::Database;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::OutstationApplication;
use crate::phys::PhysAddr;
use crate::transport::real::reader::{ReceiveStep, Receiver};
use crate::transport::real::writer::{Chunk, FrameFormatter};
use crate::util::clock::{MonotonicTime, Now};

/// Sans-I/O DNP3 outstation: the application-layer protocol state machine, with its transport and
/// link layers.
///
/// It has no clock: the driver passes the time into each call.
pub(super) struct OutstationCore<A: OutstationApplication, D: DatabaseAccess> {
    phase: Phase,
    slots: Slots,
    formatter: FrameFormatter,
    receiver: Receiver,
    level: CoreDecodeLevel,
    ctx: SessionContext<A, D>,
}

impl<A: OutstationApplication, D: DatabaseAccess> OutstationCore<A, D> {
    /// A core over the database `db` lends, receiving with `link_config`, whose timers start at
    /// `now`, logging nothing until [`Self::set_decode_level`]
    ///
    /// Unsolicited responses and link status requests go to the configured master at `remote`,
    /// such as the remote of a UDP socket, or [`PhysAddr::NONE`] on a connection with one peer.
    ///
    /// `max_read_selection` is the database's, which a deferred READ also holds. The caller reads
    /// it while it still owns the database, so constructing the core never takes its lock.
    pub(super) fn new(
        config: &OutstationConfig,
        link_config: LinkConfig,
        remote: PhysAddr,
        db: D,
        max_read_selection: u16,
        application: A,
        now: MonotonicTime,
    ) -> Self {
        let role = LinkRole::Outstation {
            self_address: config.self_address,
        };
        Self {
            phase: Phase::idle(),
            slots: Slots::new(config),
            formatter: FrameFormatter::new(role, config.outstation_address),
            receiver: Receiver::new(
                link_config,
                role,
                config.outstation_address,
                config.rx_buffer_size.value(),
            ),
            level: CoreDecodeLevel::default(),
            ctx: SessionContext::new(config, remote, db, max_read_selection, application, now),
        }
    }

    /// Log what is sent and received at `level` from now on
    pub(super) fn set_decode_level(&mut self, level: CoreDecodeLevel) {
        self.level = level;
    }

    /// Start a communication session with `master`, the link address it accepts requests from
    /// (unless it responds to any master) and sends unsolicited responses and link status requests
    /// to, over a connection whose reads return whole datagrams if `datagram_socket`.
    ///
    /// It drops any transmission staged in an earlier session, even one whose bytes weren't all
    /// written, so none continues to another master. It doesn't touch the database: the reset when
    /// a session ends re-arms it, and taking its lock here would make a session start wait behind
    /// an application's transaction.
    pub(super) fn begin_session(&mut self, master: EndpointAddress, datagram_socket: bool) {
        self.reset_session();
        self.receiver.begin(datagram_socket);
        self.ctx.destination.link = master;
    }

    /// The outstation's own link address
    pub(super) fn outstation_address(&self) -> EndpointAddress {
        self.ctx.config.outstation_address
    }

    /// Reset per-connection protocol state, what was received and the reply to it, the transport
    /// sequence and database selection between communication sessions.
    pub(super) fn reset(&mut self) {
        self.reset_session();
        self.receiver.reset();
        self.ctx.reset_database();
    }

    /// Reset what a session's transmissions need: the phase, the staged responses, the transport
    /// sequence and the session state
    fn reset_session(&mut self) {
        self.phase.reset();
        self.slots.clear();
        self.formatter.reset();
        self.ctx.state.reset();
    }

    /// Run `func` with the database, without telling anyone it changed: the core sees the change
    /// at its next `poll`
    #[cfg(test)]
    pub(super) fn transaction<R, F: FnOnce(&mut Database) -> R>(&mut self, func: F) -> R {
        self.ctx.db.with_database(func)
    }

    /// The confirm the core waits for, if any
    #[cfg(test)]
    pub(super) fn confirm_wait_info(&self) -> Option<ConfirmWaitInfo> {
        self.phase.confirm_wait_info()
    }

    /// Drive timers and outbound staging at `now`, returning either a [`Transmit`] token with the
    /// next bytes to write or a [`Wait`] token for the read arm, with the next timer deadline.
    ///
    /// A link-layer reply goes on the wire before anything else: while one waits, a staged
    /// transmission offers it first and isn't formatted until it's written, so nothing the
    /// transmission logs or numbers comes before the reply. A transmission that has started
    /// offers its next bytes, or the same bytes again if they weren't written, before anything
    /// else.
    pub(super) fn poll(&mut self, now: Now) -> Output<'_, A, D> {
        self.ctx.enter(now.monotonic);
        let _span = self.phase.span().entered();
        let formatter = match self.receiver.reply() {
            Some(_) => None,
            None => Some(&mut self.formatter),
        };
        match self
            .phase
            .poll(&mut self.slots, formatter, self.level, &mut self.ctx)
        {
            PollOutcome::Wait(deadline) => Output::Wait {
                read: Wait { core: self },
                deadline,
            },
            PollOutcome::Staged => Output::Transmit(Transmit {
                core: self,
                offer: Offer::Reply,
            }),
            PollOutcome::Transmit { len, destination } => Output::Transmit(Transmit {
                core: self,
                offer: Offer::Frame { len, destination },
            }),
        }
    }

    /// The link-layer reply waiting to be written, and where it goes
    fn reply(&self) -> Chunk<'_> {
        // a token offers the reply only while it waits
        self.receiver.reply().unwrap_or(Chunk {
            bytes: &[],
            destination: PhysAddr::NONE,
        })
    }
}

/// Output of [`OutstationCore::poll`].
#[must_use]
pub(super) enum Output<'a, A: OutstationApplication, D: DatabaseAccess> {
    /// Write these bytes, then call [`Transmit::written`] once the write completes.
    Transmit(Transmit<'a, A, D>),
    /// Nothing to transmit now: run the read arm, until it has input, the deadline passes, or
    /// something else needs the core, such as a database update.
    Wait {
        read: Wait<'a, A, D>,
        deadline: Option<MonotonicTime>,
    },
}

/// Borrow token for the next bytes of a transmission to write.
///
/// Holding `Transmit` borrows the [`OutstationCore`], statically preventing input or another
/// `poll` while a write is underway. Call [`Self::written`] once the write completes, or tear down
/// the session with [`OutstationCore::reset`] if the write fails. Dropping `Transmit` without
/// calling [`Self::written`] changes nothing, so the next `poll` offers the same bytes again.
#[must_use]
pub(super) struct Transmit<'a, A: OutstationApplication, D: DatabaseAccess> {
    core: &'a mut OutstationCore<A, D>,
    offer: Offer,
}

/// What a [`Transmit`] offers
#[derive(Copy, Clone)]
enum Offer {
    /// the link-layer reply, ahead of the staged transmission
    Reply,
    /// the next `len` bytes the formatter holds ready, for `destination`
    Frame {
        len: NonZeroU16,
        destination: PhysAddr,
    },
}

impl<'a, A: OutstationApplication, D: DatabaseAccess> Transmit<'a, A, D> {
    /// The next bytes to write, and where to: the same on every call until [`Self::written`]
    pub(super) fn bytes(&self) -> Chunk<'_> {
        match self.offer {
            Offer::Reply => self.core.reply(),
            Offer::Frame { len, destination } => Chunk {
                bytes: self.core.formatter.bytes(len),
                destination,
            },
        }
    }

    /// All of the bytes were written at `now`. After the last bytes of a transmission, commit it,
    /// which arms the timers that start when a response is sent.
    ///
    /// Returns the core while the transmission has bytes left, so the caller can poll it for the
    /// next: after a link-layer reply, the transmission it went ahead of.
    pub(super) fn written(self, now: Now) -> Option<&'a mut OutstationCore<A, D>> {
        let OutstationCore {
            phase,
            receiver,
            ctx,
            ..
        } = &mut *self.core;
        match self.offer {
            Offer::Reply => {
                receiver.reply_written();
                Some(self.core)
            }
            Offer::Frame { .. } => phase.written(ctx, now.monotonic).then_some(self.core),
        }
    }
}

/// Borrow token for the read arm: the driver steps it until it has input for the core.
///
/// Dropping it, or any token a step returns, loses nothing: a link-layer reply keeps its place,
/// ready input stays ready, and the bytes read so far stay buffered.
#[must_use]
pub(super) struct Wait<'a, A: OutstationApplication, D: DatabaseAccess> {
    core: &'a mut OutstationCore<A, D>,
}

impl<'a, A: OutstationApplication, D: DatabaseAccess> Wait<'a, A, D> {
    /// What the read arm does next: write a link-layer reply, then hand over input that is ready,
    /// then process the frames read so far, which may need a reply or complete an input, and read
    /// once none remain
    pub(super) fn step(self) -> ReadStep<'a, A, D> {
        let core = self.core;
        let _span = core.phase.span().entered();
        match core.receiver.step_logged(core.level) {
            ReceiveStep::Reply => ReadStep::Reply(Reply { core }),
            ReceiveStep::Input => ReadStep::Input(Input { core }),
            ReceiveStep::Read => ReadStep::Read(Read { core }),
            ReceiveStep::Close(fault) => ReadStep::Close(fault),
        }
    }
}

/// What [`Wait::step`] says the read arm does next
#[must_use]
pub(super) enum ReadStep<'a, A: OutstationApplication, D: DatabaseAccess> {
    /// write a link-layer reply
    Reply(Reply<'a, A, D>),
    /// read more bytes
    Read(Read<'a, A, D>),
    /// a fragment or link-layer message is ready for the core
    Input(Input<'a, A, D>),
    /// a malformed frame ends the session
    Close(LinkFault),
}

/// Borrow token for a link-layer reply to write
#[must_use]
pub(super) struct Reply<'a, A: OutstationApplication, D: DatabaseAccess> {
    core: &'a mut OutstationCore<A, D>,
}

impl<'a, A: OutstationApplication, D: DatabaseAccess> Reply<'a, A, D> {
    /// The reply, and where it goes: the same on every call until [`Self::written`]
    pub(super) fn chunk(&self) -> Chunk<'_> {
        self.core.reply()
    }

    /// The whole reply was written
    pub(super) fn written(self) -> Wait<'a, A, D> {
        self.core.receiver.reply_written();
        Wait { core: self.core }
    }
}

/// Borrow token for a read
#[must_use]
pub(super) struct Read<'a, A: OutstationApplication, D: DatabaseAccess> {
    core: &'a mut OutstationCore<A, D>,
}

impl<'a, A: OutstationApplication, D: DatabaseAccess> Read<'a, A, D> {
    /// The space to read into
    pub(super) fn space(&mut self) -> &mut [u8] {
        self.core.receiver.space()
    }

    /// `count` bytes from `source` were read into [`Self::space`]. Reading nothing changes nothing,
    /// and a count larger than the space is ignored.
    pub(super) fn received(self, count: usize, source: PhysAddr) -> Wait<'a, A, D> {
        if let Err(err) = self.core.receiver.received(count, source) {
            tracing::error!("ignoring a read of {count} bytes: {err}");
        }
        Wait { core: self.core }
    }
}

/// Borrow token for a fragment or link-layer message that is ready for the core
#[must_use]
pub(super) struct Input<'a, A: OutstationApplication, D: DatabaseAccess> {
    core: &'a mut OutstationCore<A, D>,
}

impl<'a, A: OutstationApplication, D: DatabaseAccess> Input<'a, A, D> {
    /// Process the input that arrived at `now`, staging any response to be returned by the next
    /// [`OutstationCore::poll`]. Input comes only out of the read arm, which `poll` offers only
    /// once nothing is staged.
    ///
    /// The input is taken when the future is first polled, so dropping the future before then
    /// leaves it ready. Dropping it mid-await leaves the phase in flight, so the next `poll`
    /// resets per-connection state and the database.
    ///
    /// The core takes `now` when this is called, not when the future is first polled. It's not an
    /// `async fn`, which would keep `now` in its future for as long as it runs.
    pub(super) fn handle(self, now: Now) -> impl Future<Output = ()> + 'a {
        let OutstationCore {
            phase,
            slots,
            receiver,
            level,
            ctx,
            ..
        } = self.core;
        ctx.enter(now.monotonic);
        phase.input(slots, ctx, receiver, level.application)
    }
}
