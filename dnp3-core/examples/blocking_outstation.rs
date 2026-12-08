// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A DNP3 outstation on a blocking TCP socket, with nothing but `std`: the whole integration of
//! `dnp3-core` with your own I/O, in one loop.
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
use dnp3_core::driver::{
    Input, MonotonicTime, Now, Output, PhysAddr, Read, Receive, ReceiveStep, Transmit,
};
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
fn run_session(
    outstation: &mut Core,
    mut stream: TcpStream,
    clock: &Clock,
) -> Result<(), Box<dyn Error>> {
    let mut session = outstation.begin_session(None);
    let mut updates = Updates::new(clock.instant());
    loop {
        // change the database between polls; the next poll sees the change
        updates.apply_due(&mut session, clock.instant());
        match session.poll(clock.now()) {
            Output::Transmit { tx, .. } => transmit(&mut stream, tx, clock)?,
            Output::Wait {
                receive: token,
                deadline,
                ..
            } => {
                // wait no longer than the deadline, nor than the next database update
                let until = deadline.map_or(updates.next, |deadline| {
                    clock.at(deadline).min(updates.next)
                });
                match receive(&mut stream, token, until)? {
                    Received::Input(input) => block_on(input.handle(clock.now())),
                    Received::PollAgain => {}
                    Received::Closed => return Ok(()),
                }
            }
        }
    }
}

/// Write each frame of the transmission `tx` offers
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

/// How the receive side's wait ended
enum Received<'a> {
    /// input for the outstation to handle
    Input(Input<'a, Core>),
    /// the time `receive` waited until came: poll again
    PollAgain,
    /// the master closed the connection
    Closed,
}

/// Step the receive side until it yields input, `until` comes, or the connection ends: write the
/// link-layer replies it owes, and read into the space it lends
fn receive<'a>(
    stream: &mut TcpStream,
    mut token: Receive<'a, Core>,
    until: Instant,
) -> Result<Received<'a>, Box<dyn Error>> {
    loop {
        token = match token.step() {
            ReceiveStep::Reply { reply, .. } => {
                stream.write_all(reply.chunk().bytes())?;
                reply.written()
            }
            ReceiveStep::Read { read, .. } => match read_until(stream, read, until)? {
                ControlFlow::Continue(token) => token,
                ControlFlow::Break(ended) => return Ok(ended),
            },
            ReceiveStep::Input { input, .. } => return Ok(Received::Input(input)),
            ReceiveStep::Close { fault, .. } => return Err(fault.into()),
        };
    }
}

/// Read into the space `read` lends, waiting no later than `until`, and continue with the receive
/// token after the bytes read, unless the time comes or the master closes the connection. Dropping
/// the read loses nothing
fn read_until<'a>(
    stream: &mut TcpStream,
    mut read: Read<'a, Core>,
    until: Instant,
) -> Result<ControlFlow<Received<'a>, Receive<'a, Core>>, Box<dyn Error>> {
    // a zero timeout means none, so wait at least a millisecond
    let timeout = until
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1));
    stream.set_read_timeout(Some(timeout))?;
    match stream.read(read.space()) {
        Ok(0) => Ok(ControlFlow::Break(Received::Closed)),
        Ok(count) => Ok(ControlFlow::Continue(read.received(count, PhysAddr::NONE))),
        Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            Ok(ControlFlow::Break(Received::PollAgain))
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
