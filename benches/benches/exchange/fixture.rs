// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A master and an outstation of `dnp3-core` run against each other in memory, on one thread,
//! at one instant: the clock never moves, since with keep-alives off and no automatic time
//! synchronization neither side has a timer to wait for once an exchange is done

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::hint::black_box;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use dnp3_core::app::measurement::{AnalogInput, BinaryInput, Counter, Flags};
use dnp3_core::app::{EventClasses, Variation};
use dnp3_core::driver::{Action, Core, Input, MonotonicTime, Now, PhysAddr, Read, Transmit};
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::master::{
    self, AssociationConfig, Complete, Completions, HeaderInfo, Master, MasterApplication,
    MasterConfig, MasterSetup, NoReader, ReadHandler, ReadRequest, TaskError,
};
use dnp3_core::outstation::database::Database;
use dnp3_core::outstation::{
    self, ChannelConfig, Outstation, OutstationApplication, OutstationConfig, OutstationSetup,
    OutstationTransport,
};

/// The monotonic time both sides run at
const INSTANT: MonotonicTime = MonotonicTime::from_elapsed(Duration::ZERO);

/// [`INSTANT`], with no wall time
const NOW: Now = Now::new(INSTANT, None);

/// How often both sides may each be polled at one instant before the run fails: far more than an
/// exchange needs, so only a core that never waits uses it up
const POLLS_PER_INSTANT: usize = 65_536;

/// How many bytes one direction of the in-memory link holds: more than a fragment, which is all
/// either side sends before it waits for the other
const WIRE_CAPACITY: usize = 16_384;

const MASTER_ADDRESS: u16 = 1;
const OUTSTATION_ADDRESS: u16 = 1024;

/// What one exchange delivered, as the applications saw it
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Outcome {
    /// how the read ended, or `None` if it didn't
    pub(crate) read: Option<Result<(), TaskError>>,
    /// the values the master received
    pub(crate) values: usize,
    /// a checksum of the values the master received, with their indexes and flags, in order
    pub(crate) checksum: u64,
    /// the events the outstation cleared when they were confirmed
    pub(crate) events_cleared: usize,
}

/// A master and an outstation, built and between sessions
pub(crate) struct Cores {
    master: Master<MasterApp, Slots>,
    outstation: Outstation<OutstationApp, Database>,
    observed: Rc<Observed>,
}

impl Cores {
    /// A master with an association with an outstation that has `database`
    pub(crate) fn new(database: Database) -> Self {
        let observed = Rc::new(Observed {
            fold: Cell::new(Fold::EMPTY),
            events_cleared: Cell::new(0),
            variations: RefCell::new(None),
        });

        let mut associations = MasterSetup::new();
        associations
            .add_association(
                outstation_address(),
                PhysAddr::NONE,
                AssociationConfig::default()
                    .disable_unsol_classes(EventClasses::none())
                    .enable_unsol_classes(EventClasses::none())
                    .keep_alive(None),
                MasterApp(observed.clone()),
                INSTANT,
            )
            .expect("the master has no other association");
        let master = Master::stream(
            &MasterConfig::new(EndpointAddress::try_new(MASTER_ADDRESS).unwrap()),
            associations,
            LinkErrorMode::Close,
        );

        let outstation = Outstation::new(
            &ChannelConfig::default().keep_alive(None),
            OutstationSetup::single(
                OutstationConfig::new(outstation_address()),
                database,
                OutstationApp(observed.clone()),
            ),
            OutstationTransport::stream(LinkErrorMode::Close),
            INSTANT,
        );

        Self {
            master,
            outstation,
            observed,
        }
    }

    /// Begin a session of each, connected to each other, and run them through the startup
    /// sequence
    pub(crate) fn begin(&mut self) -> Pair<'_> {
        let mut pair = Pair {
            master: self.master.begin_session(None),
            outstation: self.outstation.begin_session(None),
            observed: &self.observed,
            read: Rc::new(Cell::new(None)),
            to_master: Wire::new(),
            to_outstation: Wire::new(),
        };
        pair.settle();
        pair
    }
}

/// A session of the master and one of the outstation, connected in memory
pub(crate) struct Pair<'a> {
    master: master::Session<'a, MasterApp, Slots>,
    outstation: outstation::Session<'a, OutstationApp, Database>,
    observed: &'a Observed,
    /// where a read reports how it ended
    read: Rc<Cell<Option<Result<(), TaskError>>>>,
    to_master: Wire,
    to_outstation: Wire,
}

/// Where one side of a [`Pair`] got to in a step
enum Step {
    /// it did something, or has something due now
    Busy,
    /// it waits for bytes, or for a deadline later than now
    Idle,
}

impl Pair<'_> {
    /// Make an [`exchange`](Self::exchange), and also return the variations of the headers the
    /// master's read handler received, each once
    pub(crate) fn first_exchange(&mut self, request: ReadRequest) -> (Outcome, Vec<Variation>) {
        self.observed.variations.replace(Some(Vec::new()));
        let outcome = self.exchange(request);
        let variations = self.observed.variations.take().unwrap_or_default();
        (outcome, variations)
    }

    /// Have the master read `request`, and run both sides until neither has anything left to do
    /// at this instant. Returns what the exchange delivered
    pub(crate) fn exchange(&mut self, request: ReadRequest) -> Outcome {
        self.observed.fold.set(Fold::EMPTY);
        self.observed.events_cleared.set(0);
        self.master
            .read(outstation_address(), request, Slot(self.read.clone()))
            .expect("the master queues the read");
        self.settle();
        let fold = self.observed.fold.get();
        Outcome {
            read: self.read.take(),
            values: fold.values,
            checksum: fold.checksum,
            events_cleared: self.observed.events_cleared.get(),
        }
    }

    /// Change the outstation's database with `change`
    pub(crate) fn update_database<F: FnOnce(&mut Database)>(&mut self, change: F) {
        let mut manage = self.outstation.manage();
        let database = manage
            .database(outstation_address())
            .expect("the outstation has this address");
        change(database);
    }

    /// Run both sides until each waits for bytes or for a deadline later than now
    fn settle(&mut self) {
        for _ in 0..POLLS_PER_INSTANT {
            let master = act(
                self.master.poll(NOW),
                &mut self.to_master,
                &mut self.to_outstation,
                |input| block_on(input.handle(NOW)),
            );
            let outstation = act(
                self.outstation.poll(NOW),
                &mut self.to_outstation,
                &mut self.to_master,
                |input| block_on(input.handle(NOW)),
            );
            if let (Step::Idle, Step::Idle) = (master, outstation) {
                return;
            }
        }
        panic!("polled each side {POLLS_PER_INSTANT} times without both waiting");
    }
}

fn outstation_address() -> EndpointAddress {
    EndpointAddress::try_new(OUTSTATION_ADDRESS).unwrap()
}

/// What the applications saw during an exchange
struct Observed {
    fold: Cell<Fold>,
    events_cleared: Cell<usize>,
    /// the variations of the headers the master received, each once, while it's `Some`
    variations: RefCell<Option<Vec<Variation>>>,
}

/// The values the master received, counted and folded into a checksum (64-bit FNV-1a over
/// 64-bit words)
#[derive(Copy, Clone, Debug)]
struct Fold {
    values: usize,
    checksum: u64,
}

impl Fold {
    const EMPTY: Self = Self {
        values: 0,
        checksum: 0xcbf2_9ce4_8422_2325,
    };

    const PRIME: u64 = 0x0000_0100_0000_01b3;

    fn add(self, (index, value, flags): (u16, u64, Flags)) -> Self {
        let checksum = [u64::from(index), value, u64::from(flags.value)]
            .into_iter()
            .fold(self.checksum, |checksum, word| {
                (checksum ^ word).wrapping_mul(Self::PRIME)
            });
        Self {
            values: self.values + 1,
            checksum,
        }
    }
}

/// The master's application, which folds every value it receives into the checksum
struct MasterApp(Rc<Observed>);

impl MasterApp {
    fn fold<I: Iterator<Item = (u16, u64, Flags)>>(&self, info: HeaderInfo, values: I) {
        if let Some(variations) = self.0.variations.borrow_mut().as_mut() {
            if !variations.contains(&info.variation) {
                variations.push(info.variation);
            }
        }
        let fold = values.fold(self.0.fold.get(), Fold::add);
        self.0.fold.set(black_box(fold));
    }
}

impl ReadHandler for MasterApp {
    fn handle_binary_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryInput, u16)>,
    ) {
        self.fold(
            info,
            iter.map(|(value, index)| (index, u64::from(value.value), value.flags)),
        );
    }

    fn handle_counter(&mut self, info: HeaderInfo, iter: &mut dyn Iterator<Item = (Counter, u16)>) {
        self.fold(
            info,
            iter.map(|(value, index)| (index, u64::from(value.value), value.flags)),
        );
    }

    fn handle_analog_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInput, u16)>,
    ) {
        self.fold(
            info,
            iter.map(|(value, index)| (index, value.value.to_bits(), value.flags)),
        );
    }
}

impl MasterApplication for MasterApp {
    type RequestReader = NoReader;
    type FileReader = NoReader;
}

/// The outstation's application, which counts the events it clears
struct OutstationApp(Rc<Observed>);

impl OutstationApplication for OutstationApp {
    fn event_cleared(&mut self, _id: u64) {
        let cleared = &self.0.events_cleared;
        cleared.set(cleared.get() + 1);
    }
}

/// The family of sinks the master completes requests with
enum Slots {}

impl Completions for Slots {
    type Sink<T: 'static> = Slot<T>;
    type ReadSink<R> = Slot<Result<Box<R>, TaskError>>;
}

/// Holds the result a request is completed with until the fixture takes it
struct Slot<T>(Rc<Cell<Option<T>>>);

impl<T> Complete<T> for Slot<T> {
    fn complete(self, value: T) {
        self.0.set(Some(value));
    }
}

/// Do what one side's `action` at [`NOW`] asks: read what `incoming` holds, write what it sends to
/// `outgoing`, and handle its input with `handle`
fn act<'a, C: Core, H: FnOnce(Input<'a, C>)>(
    action: Action<'a, C>,
    incoming: &mut Wire,
    outgoing: &mut Wire,
    handle: H,
) -> Step {
    match action {
        Action::Transmit { tx, .. } => {
            transmit(tx, outgoing);
            Step::Busy
        }
        Action::Input { input, .. } => {
            handle(input);
            Step::Busy
        }
        Action::Wait { read, deadline, .. } => incoming.wait(read, deadline),
        Action::Close { fault, .. } => panic!("a session closed: {fault:?}"),
    }
}

/// Write the frames of the transmission `tx` begins into `wire`
fn transmit<C: Core>(mut tx: Transmit<'_, C>, wire: &mut Wire) {
    loop {
        wire.push(tx.chunk().bytes());
        match tx.written(NOW) {
            Some(next) => tx = next,
            None => return,
        }
    }
}

/// One direction of the in-memory link: the bytes one side wrote that the other hasn't read yet,
/// in a buffer allocated up front
struct Wire {
    bytes: Box<[u8]>,
    len: usize,
}

impl Wire {
    fn new() -> Self {
        Self {
            bytes: vec![0; WIRE_CAPACITY].into_boxed_slice(),
            len: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        let end = self.len + bytes.len();
        self.bytes[self.len..end].copy_from_slice(bytes);
        self.len = end;
    }

    /// What a side that waits does: read the bytes written to it, if there are any, or else wait
    /// for `deadline` if it's later than now
    fn wait<C: Core>(&mut self, mut read: Read<'_, C>, deadline: Option<MonotonicTime>) -> Step {
        if self.len > 0 {
            let space = read.space();
            let count = space.len().min(self.len);
            space[..count].copy_from_slice(&self.bytes[..count]);
            self.bytes.copy_within(count..self.len, 0);
            self.len -= count;
            read.received(count, PhysAddr::NONE);
            return Step::Busy;
        }
        match deadline {
            Some(deadline) if deadline <= INSTANT => Step::Busy,
            _ => Step::Idle,
        }
    }
}

/// Run `future`, whose callbacks never wait, to completion
fn block_on<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    match pin!(future).poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("a callback waited, which none of the fixture's does"),
    }
}
