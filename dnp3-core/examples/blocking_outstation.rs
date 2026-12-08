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
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant, SystemTime};

use dnp3_core::app::measurement::{AnalogInput, Flags, Time};
use dnp3_core::driver::{MonotonicTime, Now, Output, PhysAddr, ReceiveStep};
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::outstation::database::{
    Add, AnalogInputConfig, Database, DatabaseAccess, DatabaseConfig, EventBufferConfig,
    EventClass, Update, UpdateOptions,
};
use dnp3_core::outstation::{
    Outstation, OutstationApplication, OutstationConfig, OutstationTransport,
};

/// The application: every callback has a default, which suits this example
struct Application;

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
    let mut outstation = Outstation::new(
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
    outstation: &mut Outstation<Application, Database>,
    mut stream: TcpStream,
    clock: &Clock,
) -> Result<(), Box<dyn Error>> {
    let mut session = outstation.begin_session(None);
    let mut next_update = clock.instant();
    let mut value = 0.0;

    loop {
        // change the database between polls; the next poll sees the change
        if clock.instant() >= next_update {
            value += 1.0;
            let measurement = AnalogInput::new(value, Flags::ONLINE, wall_time());
            session.manage().with_database(|db| {
                db.update(0, &measurement, UpdateOptions::default());
            });
            next_update += UPDATE_PERIOD;
        }

        match session.poll(clock.now()) {
            // write each frame of the transmission
            Output::Transmit { tx, .. } => {
                let mut next = Some(tx);
                while let Some(tx) = next {
                    stream.write_all(tx.chunk().bytes())?;
                    next = tx.written(clock.now());
                }
            }
            // run the receive side until it hands over input, or until the deadline or the next
            // database update, whichever comes first
            Output::Wait {
                mut receive,
                deadline,
                ..
            } => {
                let wait_until = deadline
                    .map_or(next_update, |deadline| clock.at(deadline))
                    .min(next_update);
                loop {
                    receive = match receive.step() {
                        ReceiveStep::Reply { reply, .. } => {
                            stream.write_all(reply.chunk().bytes())?;
                            reply.written()
                        }
                        ReceiveStep::Read { mut read, .. } => {
                            // a zero timeout means none, so wait at least a millisecond
                            let timeout = wait_until
                                .saturating_duration_since(clock.instant())
                                .max(Duration::from_millis(1));
                            stream.set_read_timeout(Some(timeout))?;
                            match stream.read(read.space()) {
                                Ok(0) => return Ok(()),
                                Ok(count) => read.received(count, PhysAddr::NONE),
                                // time to poll again; dropping the read loses nothing
                                Err(err)
                                    if matches!(
                                        err.kind(),
                                        ErrorKind::WouldBlock | ErrorKind::TimedOut
                                    ) =>
                                {
                                    break;
                                }
                                Err(err) => return Err(err.into()),
                            }
                        }
                        ReceiveStep::Input { input, .. } => {
                            block_on(input.handle(clock.now()));
                            break;
                        }
                        ReceiveStep::Close { fault, .. } => return Err(fault.into()),
                    };
                }
            }
        }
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
