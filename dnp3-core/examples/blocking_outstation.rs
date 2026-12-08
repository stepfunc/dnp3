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
    Outstation, OutstationApplication, OutstationConfig, OutstationTransport, Session,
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
    let config = OutstationConfig::new(
        EndpointAddress::try_new(1024)?,
        EndpointAddress::try_new(1)?,
    )
    .unsolicited(true);
    let mut database = Database::new(DatabaseConfig::new(EventBufferConfig::all_types(100)));
    database.add(0, Some(EventClass::Class1), AnalogInputConfig::default());

    let clock = Clock::new();
    let mut outstation = Core::new(
        &config,
        OutstationTransport::stream(LinkErrorMode::Close),
        database,
        Application,
        clock.monotonic(),
    );

    let listener = TcpListener::bind("127.0.0.1:20000")?;
    loop {
        let (stream, peer) = listener.accept()?;
        println!("master connected from {peer}");
        match run_session(&mut outstation, stream, &clock) {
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
    mut stream: TcpStream,
    clock: &Clock,
) -> Result<(), Box<dyn Error>> {
    let mut session = outstation.begin_session(None);
    let mut updates = Updates::new(clock.instant());
    loop {
        // this loop applies what its application wants between polls: here, a change to the
        // database, which the next poll sees. A loop that can be asked to stop can look here too,
        // or where it writes and reads
        updates.apply_due(&mut session, clock.instant());
        match session.poll(clock.now()) {
            // a link-layer reply, or the frames of a response. A reply can carry a deadline, and
            // a write still unfinished by then ends the session
            Action::Transmit { tx, deadline, .. } => {
                let deadline = deadline.map(|deadline| clock.at(deadline));
                transmit(&mut stream, tx, deadline, clock)?;
            }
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

/// Write the bytes `tx` offers, and each frame that follows them in the same transmission, by
/// `deadline` if there is one. A write that fails, or isn't finished by then, may have left part
/// of a frame on the wire, so its error ends the session
fn transmit(
    stream: &mut TcpStream,
    mut tx: Transmit<'_, Core>,
    deadline: Option<Instant>,
    clock: &Clock,
) -> std::io::Result<()> {
    loop {
        write_until(stream, tx.chunk().bytes(), deadline)?;
        let Some(next) = tx.written(clock.now()) else {
            return Ok(());
        };
        tx = next;
    }
}

/// Write all of `bytes`, however many writes that takes, or fail with a timeout once `deadline`
/// has passed with some of them unwritten
fn write_until(
    stream: &mut TcpStream,
    mut bytes: &[u8],
    deadline: Option<Instant>,
) -> std::io::Result<()> {
    let mut tried = false;
    while !bytes.is_empty() {
        let left = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
        // a write that the deadline cut short gets no other try
        if tried && left.is_some_and(|left| left.is_zero()) {
            return Err(ErrorKind::TimedOut.into());
        }
        tried = true;
        // a zero timeout is an error, so a write whose deadline was reached as it began gets a
        // try of a millisecond
        stream.set_write_timeout(left.map(|left| left.max(Duration::from_millis(1))))?;
        let count = match stream.write(bytes) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(count) => count,
            Err(err) if err.kind() == ErrorKind::Interrupted => 0,
            Err(err) => return Err(err),
        };
        bytes = bytes.get(count..).unwrap_or_default();
    }
    Ok(())
}

/// Read into the space `read` lends, waiting no later than `until`, and tell the outstation what
/// was read. Breaks when the master closed the connection. If the time comes first, or has come
/// already, nothing was read, and dropping the read loses nothing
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
        Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            Ok(ControlFlow::Continue(()))
        }
        Err(err) => Err(err.into()),
    }
}

/// Analog input 0, which the example changes every second
struct Updates {
    value: f64,
    /// when it changes next
    next: Instant,
}

impl Updates {
    /// Changes starting `now`
    fn new(now: Instant) -> Self {
        Self {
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
        session.manage().with_database(|db| {
            db.update(0, &measurement, UpdateOptions::default());
        });
        self.next += UPDATE_PERIOD;
    }
}

/// Run `future` to completion on this thread. The application's callbacks here never wait, so it
/// completes the first time it's polled.
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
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
