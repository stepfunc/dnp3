// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A DNP3 master on a blocking TCP socket, with only the standard library: the whole
//! integration of dnp3-core with your own I/O, in one loop that polls a session and does the
//! one thing each poll returns. It's the master counterpart of `blocking_outstation`.
//!
//! It connects to 127.0.0.1:20000 as master 1 of outstation 1024. On each connection the master
//! runs its startup sequence, which reads every class. A poll reads every class again: each run
//! is due ten seconds after the one before it ends. It prints the binary, counter and analog
//! values it receives, unsolicited ones included, and how its tasks end. Other types, such as
//! octet strings, go to the handlers it leaves empty. When the connection is lost, it connects
//! again five seconds later.
//!
//! Start an outstation for it to talk to, either the dnp3 crate's example or this crate's
//! `blocking_outstation`, then the master:
//!
//! ```text
//! cargo run -p example-outstation -- tcp-server
//! cargo run -p dnp3-core --features std --example blocking_master
//! ```

use std::error::Error;
use std::fmt::Display;
use std::future::Future;
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::net::TcpStream;
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use dnp3_core::app::measurement::{
    AnalogInput, AnalogOutputStatus, BinaryInput, BinaryOutputStatus, Counter,
    DoubleBitBinaryInput, Flags, FrozenCounter, Time,
};
use dnp3_core::app::{FunctionCode, Period, ResponseHeader, Sequence, Timestamp};
use dnp3_core::driver::{Action, EndReason, MonotonicTime, Now, PhysAddr, Read, Transmit};
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::master::{
    AssociationConfig, Classes, Complete, Completions, HeaderInfo, Master, MasterApplication,
    MasterConfig, MasterSetup, NoReader, ReadHandler, ReadRequest, ReadType, Session, TaskError,
    TaskType,
};

/// The application of the association, which prints the binary, counter and analog values the
/// master receives, and how its tasks end
struct Application;

/// The results of requests go nowhere: this example makes none
struct NoRequests;

/// The master this example runs
type Core = Master<Application, NoRequests>;

/// Where the outstation listens
const OUTSTATION: &str = "127.0.0.1:20000";

/// How long after one run of the poll ends the next is due
const POLL_PERIOD: Period = Period::from_secs(10);

/// How long the master waits before it connects again
const RETRY_DELAY: Duration = Duration::from_secs(5);

fn main() -> Result<(), Box<dyn Error>> {
    let clock = Clock::new();

    // an association's startup sequence disables unsolicited responses, reads every class, and
    // enables unsolicited responses again. The poll repeats the read
    let mut setup = MasterSetup::new();
    setup
        .add_association(
            EndpointAddress::try_new(1024)?,
            PhysAddr::NONE,
            AssociationConfig::default(),
            Application,
            clock.monotonic(),
        )?
        .add_poll(
            ReadRequest::new().add_classes(Classes::all()),
            POLL_PERIOD,
            clock.monotonic(),
        );

    let config = MasterConfig::new(EndpointAddress::try_new(1)?);
    let mut master = Core::stream(&config, setup, LinkErrorMode::Close);

    // connecting, and when to try again, are the I/O code's business. The master outlives its
    // connections: the poll keeps its schedule from one session to the next
    loop {
        match TcpStream::connect(OUTSTATION) {
            Ok(stream) => {
                println!("connected to {OUTSTATION}");
                let reason = run_session(&mut master, stream, &clock);
                println!("session ended: {reason}");
            }
            Err(err) => println!("can't connect to {OUTSTATION}: {err}"),
        }
        thread::sleep(RETRY_DELAY);
    }
}

/// Run a session of `master` on `stream` until the connection is lost or an error ends it, then
/// end the session with the reason, which the master reports to the task it was running.
/// Returns the reason.
fn run_session(master: &mut Core, mut stream: TcpStream, clock: &Clock) -> EndReason {
    let mut session = master.begin_session(None);
    let Err(reason) = run_until_ended(&mut session, &mut stream, clock);
    session.end(reason);
    reason
}

/// This is the whole I/O loop: poll the session, and do the one thing the poll returns. The
/// master decides the order of everything it sends, handles and times out, so the loop keeps
/// nothing between two polls. It stops only with the reason the session ends for.
fn run_until_ended(
    session: &mut Session<'_, Application, NoRequests>,
    stream: &mut TcpStream,
    clock: &Clock,
) -> Result<!, EndReason> {
    loop {
        match session.poll(clock.now()) {
            // a link-layer reply, or the frames of a request or a confirm. This loop lets a write
            // take as long as it takes: a write that fails ends the session
            Action::Transmit { tx, .. } => transmit(stream, tx, clock)?,
            // never cut short: it runs the application's callbacks, which print the measurements
            Action::Input { input, .. } => block_on(input.handle(clock.now())),
            // nothing else asks anything of this master, so only bytes and the deadline end the
            // wait. A loop that takes requests, or can be asked to stop, looks for them here too
            Action::Wait { read, deadline, .. } => {
                // a deadline too far off to represent is no deadline
                let until = deadline.and_then(|deadline| clock.at(deadline));
                read_until(stream, read, until)?;
            }
            Action::Close { fault, .. } => return Err(EndReason::Link(fault)),
        }
    }
}

/// Write the bytes `tx` offers, and each frame that follows them in the same transmission
fn transmit(
    stream: &mut TcpStream,
    mut tx: Transmit<'_, Core>,
    clock: &Clock,
) -> Result<(), EndReason> {
    loop {
        stream.write_all(tx.chunk().bytes()).map_err(io_fault)?;
        let Some(next) = tx.written(clock.now()) else {
            return Ok(());
        };
        tx = next;
    }
}

/// Read into the space `read` lends, waiting no later than `until`, or for as long as it takes
/// when the master has no deadline, and tell the master what was read. Fails when the outstation
/// closed the connection. If the time comes first, or has come already, or a signal interrupts
/// the read, nothing was read, and dropping the read loses nothing: the next poll returns the
/// deadline again
fn read_until(
    stream: &mut TcpStream,
    mut read: Read<'_, Core>,
    until: Option<Instant>,
) -> Result<(), EndReason> {
    // a zero timeout is an error, and there is nothing to wait for: the master has something
    // due, which the next poll runs
    let timeout = until.map(|until| until.saturating_duration_since(Instant::now()));
    if timeout.is_some_and(|timeout| timeout.is_zero()) {
        return Ok(());
    }
    stream.set_read_timeout(timeout).map_err(io_fault)?;
    match stream.read(read.space()) {
        Ok(0) => Err(EndReason::Disconnected),
        Ok(count) => {
            read.received(count, PhysAddr::NONE);
            Ok(())
        }
        Err(err) if is_retry(err.kind()) => Ok(()),
        Err(err) => Err(io_fault(err)),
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

/// The reason a session ends for when a read or a write fails
fn io_fault(err: io::Error) -> EndReason {
    EndReason::Io(err.kind().into())
}

impl ReadHandler for Application {
    async fn begin_fragment(&mut self, read_type: ReadType, header: ResponseHeader) {
        println!("{read_type:?}: {} {}", header.iin.iin1, header.iin.iin2);
    }

    fn handle_binary_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryInput, u16)>,
    ) {
        for (x, index) in iter {
            print_point(info, index, x.value, x.flags, x.time);
        }
    }

    fn handle_double_bit_binary_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (DoubleBitBinaryInput, u16)>,
    ) {
        for (x, index) in iter {
            print_point(info, index, x.value, x.flags, x.time);
        }
    }

    fn handle_binary_output_status(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryOutputStatus, u16)>,
    ) {
        for (x, index) in iter {
            print_point(info, index, x.value, x.flags, x.time);
        }
    }

    fn handle_counter(&mut self, info: HeaderInfo, iter: &mut dyn Iterator<Item = (Counter, u16)>) {
        for (x, index) in iter {
            print_point(info, index, x.value, x.flags, x.time);
        }
    }

    fn handle_frozen_counter(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (FrozenCounter, u16)>,
    ) {
        for (x, index) in iter {
            print_point(info, index, x.value, x.flags, x.time);
        }
    }

    fn handle_analog_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInput, u16)>,
    ) {
        for (x, index) in iter {
            print_point(info, index, x.value, x.flags, x.time);
        }
    }

    fn handle_analog_output_status(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogOutputStatus, u16)>,
    ) {
        for (x, index) in iter {
            print_point(info, index, x.value, x.flags, x.time);
        }
    }
}

impl MasterApplication for Application {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn on_task_success(&mut self, task_type: TaskType, _function: FunctionCode, _seq: Sequence) {
        println!("{task_type:?} succeeded");
    }

    fn on_task_fail(&mut self, task_type: TaskType, error: TaskError) {
        println!("{task_type:?} failed: {error}");
    }
}

/// Print the point with `index` of the header `info` describes
fn print_point<V: Display>(
    info: HeaderInfo,
    index: u16,
    value: V,
    flags: Flags,
    time: Option<Time>,
) {
    let variation = info.variation;
    let flags = flags.value;
    match time {
        Some(Time::Synchronized(time)) => {
            println!("  {variation} {index}: {value} flags=0x{flags:02X} time={time}");
        }
        Some(Time::Unsynchronized(time)) => {
            println!(
                "  {variation} {index}: {value} flags=0x{flags:02X} time={time} (unsynchronized)"
            );
        }
        None => println!("  {variation} {index}: {value} flags=0x{flags:02X}"),
    }
}

/// A program that makes requests gives each a sink it can wait on or look at afterwards, such as
/// a channel or a shared cell
impl Completions for NoRequests {
    type Sink<T: 'static> = Discard;
    type ReadSink<R> = Discard;
}

/// A sink that drops the result it's completed with
struct Discard;

impl<T> Complete<T> for Discard {
    fn complete(self, _value: T) {}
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

/// The monotonic time the master runs on: the time since the clock started
struct Clock {
    start: Instant,
}

impl Clock {
    fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }

    /// The time since the clock started
    fn monotonic(&self) -> MonotonicTime {
        MonotonicTime::from_elapsed(self.start.elapsed())
    }

    /// The time to pass the master: the monotonic time its timers run on, and the wall time,
    /// which a master reads only to synchronize an outstation's time
    fn now(&self) -> Now {
        let wall = Timestamp::try_from_system_time(SystemTime::now());
        Now::new(self.monotonic(), wall)
    }

    /// The instant of a deadline the master returned, or `None` if it's too far off to represent
    fn at(&self, time: MonotonicTime) -> Option<Instant> {
        self.start.checked_add(time.to_elapsed())
    }
}
