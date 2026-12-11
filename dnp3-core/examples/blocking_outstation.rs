// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A DNP3 outstation on a blocking TCP socket, with nothing but `std`: the whole integration of
//! `dnp3-core` with your own I/O, in one loop that polls a session and does the one thing each
//! poll returns.
//!
//! It listens on 127.0.0.1:20000 as outstation 1024 for master 1, serves one master at a time, and
//! changes analog input 0 every second, which creates a class 1 event that goes out in an
//! unsolicited response once the master enables them.
//!
//! ```text
//! cargo run -p dnp3-core --features std --example blocking_outstation
//! ```

use std::error::Error;
use std::future::Future;
use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::ops::ControlFlow;
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant, SystemTime};

use dnp3_core::app::measurement::{AnalogInput, Flags, Time};
use dnp3_core::driver::{Action, MonotonicTime, Now, PhysAddr, Read, Transmit};
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::outstation::database::{
    Add, AnalogInputConfig, Database, DatabaseAccess, DatabaseConfig, EventBufferConfig,
    EventClass, Update, UpdateOptions,
};
use dnp3_core::outstation::{
    ChannelConfig, Outstation, OutstationApplication, OutstationConfig, OutstationSetup,
    OutstationTransport, Session,
};

/// The application: every callback has a default, which suits this example
struct Application;

/// The outstation this example runs, over a database it owns
type Core = Outstation<Application, Database>;

impl OutstationApplication for Application {}

/// How often analog input 0 changes, which is also the longest the loop blocks in a read, so the
/// change goes out promptly
const UPDATE_PERIOD: Duration = Duration::from_secs(1);

fn main() -> Result<(), Box<dyn Error>> {
    // unsolicited responses let the master enable them, so a change goes out without a poll
    let address = EndpointAddress::try_new(1024)?;
    let config = OutstationConfig::new(address, EndpointAddress::try_new(1)?).unsolicited(true);
    let mut database = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(100)));
    database.add(0, Some(EventClass::Class1), AnalogInputConfig::default());

    // a channel of this one outstation
    let mut setup = OutstationSetup::new();
    setup.add_outstation(config, database, Application)?;

    let clock = Clock::new();
    let mut outstation = Core::new(
        &ChannelConfig::default(),
        setup,
        OutstationTransport::stream(LinkErrorMode::Close),
        clock.monotonic(),
    );

    let listener = TcpListener::bind("127.0.0.1:20000")?;
    loop {
        let (stream, peer) = listener.accept()?;
        println!("master connected from {peer}");
        match run_session(&mut outstation, address, stream, &clock) {
            Ok(()) => println!("master disconnected"),
            Err(err) => println!("session ended: {err}"),
        }
    }
}

/// Run a session of `outstation` on `stream` until the master disconnects or an error ends it.
/// Dropping the session when this returns ends it.
///
/// This is the whole I/O loop: poll the session, and do the one thing the poll returns. The
/// outstation decides the order of everything it sends, handles and times out, so the loop keeps
/// nothing between two polls.
fn run_session(
    outstation: &mut Core,
    address: EndpointAddress,
    mut stream: TcpStream,
    clock: &Clock,
) -> Result<(), Box<dyn Error>> {
    let mut session = outstation.begin_session(None);
    let mut updates = Updates::new(address, clock.instant());
    loop {
        // this loop applies what its application wants between polls: here, a change to the
        // database, which the next poll sees. A loop that can be asked to stop can look here too,
        // or where it writes and reads
        updates.apply_due(&mut session, clock.instant());
        match session.poll(clock.now()) {
            // a link-layer reply, or the frames of a response. This loop lets a write take as
            // long as it takes: a write that fails ends the session
            Action::Transmit { tx, .. } => transmit(&mut stream, tx, clock)?,
            // never cut short: it runs the application's callbacks
            Action::Input { input, .. } => block_on(input.handle(clock.now())),
            Action::Wait { read, deadline, .. } => {
                // wait no longer than the deadline, nor than the next database update
                let until = deadline.map_or(updates.next, |deadline| {
                    clock.at(deadline).min(updates.next)
                });
                if read_until(&mut stream, read, until)?.is_break() {
                    return Ok(());
                }
            }
            Action::Close { fault, .. } => return Err(fault.into()),
        }
    }
}

/// Write the bytes `tx` offers, and each frame that follows them in the same transmission
fn transmit(
    stream: &mut TcpStream,
    mut tx: Transmit<'_, Core>,
    clock: &Clock,
) -> std::io::Result<()> {
    loop {
        stream.write_all(tx.chunk().bytes())?;
        let Some(next) = tx.written(clock.now()) else {
            return Ok(());
        };
        tx = next;
    }
}

/// Read into the space `read` lends, waiting no later than `until`, and tell the outstation what
/// was read. Breaks when the master closed the connection. If the time comes first, or has come
/// already, or a signal interrupts the read, nothing was read, and dropping the read loses nothing
fn read_until(
    stream: &mut TcpStream,
    mut read: Read<'_, Core>,
    until: Instant,
) -> Result<ControlFlow<()>, Box<dyn Error>> {
    // a zero timeout is an error, and there is nothing to wait for: the outstation has
    // something due, which the next poll runs
    let timeout = until.saturating_duration_since(Instant::now());
    if timeout.is_zero() {
        return Ok(ControlFlow::Continue(()));
    }
    stream.set_read_timeout(Some(timeout))?;
    match stream.read(read.space()) {
        Ok(0) => Ok(ControlFlow::Break(())),
        Ok(count) => {
            read.received(count, PhysAddr::NONE);
            Ok(ControlFlow::Continue(()))
        }
        Err(err) if is_retry(err.kind()) => Ok(ControlFlow::Continue(())),
        Err(err) => Err(err.into()),
    }
}

/// Whether a read failed only because its timeout passed or a signal interrupted it, which
/// leaves the connection as it was
fn is_retry(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

/// Analog input 0 of the outstation at `address`, which the example changes every second
struct Updates {
    address: EndpointAddress,
    value: f64,
    /// when it changes next
    next: Instant,
}

impl Updates {
    /// Changes to the outstation at `address` starting `now`
    fn new(address: EndpointAddress, now: Instant) -> Self {
        Self {
            address,
            value: 0.0,
            next: now,
        }
    }

    /// Change the value through `session`'s access to the database, if it's due at `now`
    fn apply_due(&mut self, session: &mut Session<'_, Application, Database>, now: Instant) {
        if now < self.next {
            return;
        }
        self.value += 1.0;
        let measurement = AnalogInput::new(self.value, Flags::ONLINE, wall_time());
        if let Some(database) = session.manage().database(self.address) {
            database.with_database(|db| {
                db.update(0, &measurement, UpdateOptions::default());
            });
        }
        self.next += UPDATE_PERIOD;
    }
}

/// Run `future` to completion on this thread. The application's callbacks here never wait, so it
/// completes the first time it's polled. One that doesn't is a bug in this example: nothing here
/// would wake it, so it fails loudly instead of polling forever.
fn block_on<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    match pin!(future).poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("a callback waited, which this example's loop can't do"),
    }
}

/// The monotonic time the outstation runs on: the time since the clock started
struct Clock {
    start: Instant,
}

impl Clock {
    fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }

    fn instant(&self) -> Instant {
        Instant::now()
    }

    /// The time since the clock started
    fn monotonic(&self) -> MonotonicTime {
        MonotonicTime::from_elapsed(self.start.elapsed())
    }

    /// The time to pass the outstation, which never reads the wall time
    fn now(&self) -> Now {
        Now::new(self.monotonic(), None)
    }

    /// The instant of a deadline the outstation returned
    fn at(&self, time: MonotonicTime) -> Instant {
        self.start + time.to_elapsed()
    }
}

/// The wall time, as a measurement's timestamp
fn wall_time() -> Time {
    let millis = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(0));
    Time::synchronized(millis)
}
