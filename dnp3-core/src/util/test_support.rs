// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Test support shared across the crate: the configuration every property runs with
//! ([`proptest_config`]), the wall-clock watchdog and the paused runtime, the wall-clock bound of a
//! synchronous test ([`WallClockBound`]), the poll budget of a synchronous core harness
//! ([`Progress`]), how it feeds a core's read arm ([`feed`]) and collects what the core sends
//! ([`FrameCollector`], [`Sent`]), table rows that name themselves
//! when they fail ([`named_case`]), polling a future once, link frames, outstation and TLS
//! configurations, and timelines of the states a listener reports

use alloc::sync::Arc;
use core::fmt::{Debug, Display};
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};
use core::time::Duration;
use std::io::Write;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::app::{Listener, MaybeAsync};
use crate::link::constant::LINK_HEADER_LENGTH;
use crate::link::{test_data, EndpointAddress, LinkRole};
use crate::outstation::database::{DatabaseConfig, EventBufferConfig};
use crate::outstation::{
    OutstationApplication, OutstationBuilder, OutstationConfig, OutstationTask,
};
use crate::phys::PhysAddr;
use crate::transport::real::token::{Core, Input, ReadStep, Wait};
use crate::util::clock::MonotonicTime;

/// request link status from outstation 1024 to master 1, and the master's reply
pub(crate) const OUTSTATION_REQUEST: [u8; 10] =
    [0x05, 0x64, 0x05, 0x49, 0x01, 0x00, 0x00, 0x04, 0xD2, 0x36];
pub(crate) const MASTER_REPLY: [u8; 10] =
    [0x05, 0x64, 0x05, 0x8B, 0x00, 0x04, 0x01, 0x00, 0x2E, 0xF7];

/// request link status from master 1 to outstation 1024, and the outstation's reply
pub(crate) const MASTER_REQUEST: [u8; 10] =
    [0x05, 0x64, 0x05, 0xC9, 0x00, 0x04, 0x01, 0x00, 0x98, 0x81];
pub(crate) const OUTSTATION_REPLY: [u8; 10] =
    [0x05, 0x64, 0x05, 0x0B, 0x01, 0x00, 0x00, 0x04, 0x64, 0x40];

/// an ACK from outstation 1024 to master 1
pub(crate) const ACK_FROM_OUTSTATION: [u8; 10] =
    [0x05, 0x64, 0x05, 0x00, 0x01, 0x00, 0x00, 0x04, 0x27, 0x70];

/// the link header of unconfirmed user data from outstation 1024 to master 1 holding 5 bytes
pub(crate) const NULL_UNSOLICITED_HEADER: [u8; 10] =
    [0x05, 0x64, 0x0A, 0x44, 0x01, 0x00, 0x00, 0x04, 0x67, 0x88];

/// What a synchronous core harness recorded its core transmitting: an application fragment, or a
/// link status request
#[derive(Debug, PartialEq)]
pub(crate) enum Sent {
    Fragment(Vec<u8>),
    LinkStatusRequest,
}

/// An outstation application that keeps every default
pub(crate) struct NullApplication;
impl OutstationApplication for NullApplication {}

/// The configuration of outstation `outstation` answering master `master`, with unsolicited
/// responses on: the null unsolicited response is the first thing a running session sends
pub(crate) fn outstation_config(outstation: u16, master: u16) -> OutstationConfig {
    OutstationConfig::new(
        EndpointAddress::try_new(outstation).unwrap(),
        EndpointAddress::try_new(master).unwrap(),
    )
    .unsolicited(true)
}

/// A builder of the outstation `config` describes, with an empty database that buffers no events
pub(crate) fn outstation_builder(config: OutstationConfig) -> OutstationBuilder {
    OutstationBuilder::new(config, DatabaseConfig::new(EventBufferConfig::all_types(0)))
}

/// Spawn `task` with handlers that do nothing
pub(crate) fn spawn_null_outstation(task: OutstationTask) {
    tokio::spawn(task.run(NullApplication));
}

/// The self-signed certificates in `certs/self_signed`: the client (master, or outstation client)
/// holds entity1's key and expects entity2's certificate, and the server the reverse
#[cfg(feature = "enable-tls")]
pub(crate) mod tls {
    use alloc::sync::Arc;
    use core::net::Ipv4Addr;
    use core::time::Duration;
    use std::path::PathBuf;

    use sfio_rustls_config::ProtocolVersions;
    use tokio::io::DuplexStream;
    use tokio_rustls::rustls;
    use tokio_rustls::rustls::pki_types::{IpAddr, ServerName};
    use tokio_rustls::{client, server, TlsAcceptor, TlsConnector};

    use crate::tcp::tls::{MinTlsVersion, TlsClientConfig, TlsServerConfig};

    /// The path of a file in the self-signed certificate directory
    pub(crate) fn cert(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../certs/self_signed")
            .join(name)
    }

    /// The path of a file in the certificate authority directory
    pub(crate) fn ca_chain(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../certs/ca_chain")
            .join(name)
    }

    pub(crate) fn client_config(min: MinTlsVersion) -> TlsClientConfig {
        TlsClientConfig::self_signed(
            &cert("entity2_cert.pem"),
            &cert("entity1_cert.pem"),
            &cert("entity1_key.pem"),
            None,
            min,
        )
        .unwrap()
    }

    pub(crate) fn server_config(min: MinTlsVersion) -> TlsServerConfig {
        TlsServerConfig::self_signed(
            &cert("entity1_cert.pem"),
            &cert("entity2_cert.pem"),
            &cert("entity2_key.pem"),
            None,
            min,
        )
        .unwrap()
    }

    /// The client of [`client_config`], built with rustls directly instead of this crate's
    /// configuration
    pub(crate) fn rustls_client(versions: ProtocolVersions) -> rustls::ClientConfig {
        sfio_rustls_config::client::self_signed(
            versions,
            &cert("entity2_cert.pem"),
            &cert("entity1_cert.pem"),
            &cert("entity1_key.pem"),
            None,
        )
        .unwrap()
    }

    /// The server of [`server_config`], built with rustls directly instead of this crate's
    /// configuration
    pub(crate) fn rustls_server(versions: ProtocolVersions) -> rustls::ServerConfig {
        sfio_rustls_config::server::self_signed(
            versions,
            &cert("entity1_cert.pem"),
            &cert("entity2_cert.pem"),
            &cert("entity2_key.pem"),
            None,
        )
        .unwrap()
    }

    /// A TLS client and server that completed their handshake over a duplex whose buffers hold
    /// 64 bytes, too few for the ciphertext of one link frame
    pub(crate) async fn bounded_duplex() -> (
        client::TlsStream<DuplexStream>,
        server::TlsStream<DuplexStream>,
    ) {
        let client_config = rustls_client(MinTlsVersion::V12.into());
        let mut server_config = rustls_server(MinTlsVersion::V12.into());
        // session tickets are written after the client handshake completes and would fill the
        // duplex, stalling the server handshake
        server_config.send_tls13_tickets = 0;

        let (client_io, server_io) = tokio::io::duplex(64);
        let connector = TlsConnector::from(Arc::new(client_config));
        let acceptor = TlsAcceptor::from(Arc::new(server_config));
        let server_name = ServerName::IpAddress(IpAddr::V4(Ipv4Addr::UNSPECIFIED.into()));
        let (client, server) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                connector.connect(server_name, client_io),
                acceptor.accept(server_io)
            )
        })
        .await
        .expect("timed out");
        (client.unwrap(), server.unwrap())
    }
}

/// The configuration of a property that runs `cases` cases
///
/// Every `proptest!` block in the crate uses this, so the number a property passes is its budget
/// (unless `PROPTEST_CASES` is set, which proptest applies to every property).
///
/// Ordinary runs keep proptest's failure persistence: a failing property saves its seed under
/// `dnp3/proptest-regressions/` (never committed), and later runs replay that seed before any new
/// case until the file is deleted. A failure a property finds becomes an example test.
///
/// Setting proptest's `PROPTEST_DISABLE_FAILURE_PERSISTENCE` (to any value) turns persistence off:
/// saved seeds are neither replayed nor written. Runs that measure a property, such as counting how
/// often it reaches a case or whether it catches a mutation, set it and leave `PROPTEST_CASES`
/// unset, because a saved seed, perhaps found under another mutation, would otherwise be replayed
/// before any new case and make the property look stronger than it is.
///
/// ```text
/// PROPTEST_DISABLE_FAILURE_PERSISTENCE=1 cargo test -p dnp3 --lib -- <property>
/// ```
pub(crate) fn proptest_config(cases: u32) -> proptest::test_runner::Config {
    proptest::test_runner::Config::with_cases(cases)
}

/// Poll a future once with a waker that does nothing
pub(crate) fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

/// The output of `future`, which is ready the first time it's polled
pub(crate) fn ready_now<F: Future>(future: F) -> F::Output {
    match poll_once(core::pin::pin!(future)) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("the future wasn't ready"),
    }
}

/// How long a test may run in wall-clock time before [`watchdog`] fails it
const WATCHDOG: Duration = Duration::from_secs(30);

/// How long a test may take to fail after [`WATCHDOG`] expires before the process is aborted
const ABORT_GRACE: Duration = Duration::from_secs(5);

/// Run a test body, failing it if it takes longer than [`WATCHDOG`] of wall-clock time
///
/// A paused clock can't bound a test: it only advances to pending timers, so a test waiting for
/// something that never happens would hang. A thread outside the runtime measures real time, and
/// it isn't a timer, so it doesn't change when a paused clock advances.
///
/// The test fails by panicking when the runtime next polls it. A test that never yields, such as
/// one busy-looping on a current-thread runtime, is never polled again, so the thread aborts the
/// process if the test still hasn't finished [`ABORT_GRACE`] after the watchdog expired.
pub(crate) async fn watchdog<T>(test: impl Future<Output = T>) -> T {
    let name = std::thread::current()
        .name()
        .unwrap_or("<unnamed>")
        .to_owned();
    let (expired_tx, expired_rx) = tokio::sync::oneshot::channel::<()>();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let settled = Arc::new(AtomicBool::new(false));
    let _finished = Finished {
        settled: settled.clone(),
        _wake: done_tx,
    };
    std::thread::spawn(move || {
        use std::sync::mpsc::RecvTimeoutError;
        if let Err(RecvTimeoutError::Timeout) = done_rx.recv_timeout(WATCHDOG) {
            // the test may have finished meanwhile and dropped the receiver
            let _: Result<(), ()> = expired_tx.send(());
            if let Err(RecvTimeoutError::Timeout) = done_rx.recv_timeout(ABORT_GRACE) {
                // the test may finish after the timeout, so only abort if it hasn't settled first
                if settled.swap(true, Ordering::SeqCst) {
                    return;
                }
                // the test harness captures eprintln!, and the capture is lost when aborting
                drop(writeln!(
                    std::io::stderr(),
                    "test {name} didn't finish within {WATCHDOG:?} of wall-clock time, \
                     and didn't yield to fail within {ABORT_GRACE:?} more; aborting"
                ));
                std::process::abort();
            }
        }
    });
    tokio::select! {
        output = test => output,
        _ = expired_rx => panic!("the test didn't finish within {WATCHDOG:?} of wall-clock time"),
    }
}

/// Aborts the process unless it is dropped within [`WATCHDOG`] of wall-clock time
///
/// A synchronous test can't be interrupted to fail, so a test stuck in a call that never returns
/// is ended by aborting. A fixture that owns one bounds the test for as long as the fixture lives;
/// the test's own panics fail it as usual, since unwinding drops the bound.
pub(crate) struct WallClockBound {
    _finished: Finished,
}

impl WallClockBound {
    pub(crate) fn new() -> Self {
        let name = std::thread::current()
            .name()
            .unwrap_or("<unnamed>")
            .to_owned();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let settled = Arc::new(AtomicBool::new(false));
        let finished = Finished {
            settled: settled.clone(),
            _wake: done_tx,
        };
        std::thread::spawn(move || {
            use std::sync::mpsc::RecvTimeoutError;
            if let Err(RecvTimeoutError::Timeout) = done_rx.recv_timeout(WATCHDOG) {
                // the test may finish as the wait expires, so only abort if it hasn't settled first
                if settled.swap(true, Ordering::SeqCst) {
                    return;
                }
                // the test harness captures eprintln!, and the capture is lost when aborting
                drop(writeln!(
                    std::io::stderr(),
                    "test {name} didn't finish within {WATCHDOG:?} of wall-clock time; aborting"
                ));
                std::process::abort();
            }
        });
        Self {
            _finished: finished,
        }
    }
}

/// How many times a step of a synchronous core harness may poll the core, or its input future, at
/// one instant of the test clock
///
/// A core is polled a few times at an instant for each transmission it makes there, so a core that
/// keeps asking to be polled without waiting for input or time uses this up quickly.
pub(crate) const POLLS_PER_INSTANT: usize = 64;

/// The polls of one step of a synchronous core harness at the latest instant it polled at
pub(crate) struct Progress {
    step: &'static str,
    instant: Option<MonotonicTime>,
    polls: usize,
}

impl Progress {
    pub(crate) fn new(step: &'static str) -> Self {
        Self {
            step,
            instant: None,
            polls: 0,
        }
    }

    /// Count a poll at `now`, failing the step if the core was polled too often at that instant
    pub(crate) fn poll_at(&mut self, now: MonotonicTime) {
        if self.instant != Some(now) {
            self.instant = Some(now);
            self.polls = 0;
        }
        self.polls = self.polls.saturating_add(1);
        assert!(
            self.polls <= POLLS_PER_INSTANT,
            "{}: the core was polled more than {POLLS_PER_INSTANT} times at {now:?} without \
             waiting for input or time",
            self.step
        );
    }

    /// Whether a core polled at `now` that returned `deadline` waits: a driver sleeping until a
    /// deadline already due wakes at once and polls again, so the step must too, within this
    /// budget
    pub(crate) fn waits(deadline: Option<MonotonicTime>, now: MonotonicTime) -> bool {
        deadline.is_none_or(|due| due > now)
    }
}

/// Feed the read arm `wait` the bytes `bytes`, read from `source` as many at a time as it lends
/// space for, until it yields input or has read them all without any. Fails if the core replies
/// to them or closes the session
pub(crate) fn feed<'a, C: Core>(
    mut wait: Wait<'a, C>,
    mut bytes: &[u8],
    source: PhysAddr,
) -> Option<Input<'a, C>> {
    loop {
        wait = match wait.step() {
            ReadStep::Read {
                read: mut space, ..
            } => {
                if bytes.is_empty() {
                    return None;
                }
                let count = space
                    .space()
                    .iter_mut()
                    .zip(bytes)
                    .map(|(dest, src)| *dest = *src)
                    .count();
                bytes = bytes.get(count..).unwrap_or_default();
                space.received(count, source)
            }
            ReadStep::Input { input, .. } => return Some(input),
            ReadStep::Reply { .. } => panic!("unexpected link-layer reply"),
            ReadStep::Close { fault, .. } => panic!("the core closed the session: {fault}"),
        };
    }
}

/// Collects the frames a synchronous core harness has its core write into what each transmission
/// carries: an application fragment, or a link status request
///
/// Each frame must be the role's unconfirmed user data or its link status request, and go where
/// the frames before it in the transmission went. Only the first segment of a fragment carries FIR,
/// and only the last carries FIN, which must agree with whether `written` ended the transmission.
/// A link status request is a transmission of its own, and a transmission takes no more than a
/// bound of frames.
pub(crate) struct FrameCollector {
    /// the link control field of the role's unconfirmed user data
    user_data: u8,
    /// the link control field of the role's link status request
    link_status: u8,
    /// the most frames a transmission takes
    most: usize,
    /// where the frames of the transmission so far went
    destination: Option<EndpointAddress>,
    /// the frames of the transmission so far
    frames: usize,
    /// the fragment their segments carry
    fragment: Vec<u8>,
}

/// What a frame a core wrote is, to a [`FrameCollector`]
#[derive(Debug, PartialEq)]
enum Frame {
    LinkStatusRequest,
    Segment { fir: bool, fin: bool, data: Vec<u8> },
}

impl FrameCollector {
    /// A collector of the frames an endpoint in `role` writes, of transmissions of up to `most`
    /// frames
    pub(crate) fn new(role: LinkRole, most: usize) -> Self {
        // DIR is set on the frames of a master, and PRM on both of these
        let dir = match role {
            LinkRole::Master => 0x80,
            LinkRole::Outstation { .. } => 0x00,
        };
        Self {
            user_data: dir | 0x44,
            link_status: dir | 0x49,
            most,
            destination: None,
            frames: 0,
            fragment: Vec::new(),
        }
    }

    /// Whether no transmission is partly collected
    pub(crate) fn is_empty(&self) -> bool {
        self.frames == 0
    }

    /// Collect `frame`, which `ended` its transmission or not, returning the destination of the
    /// transmission and what it carried once it has ended
    pub(crate) fn collect(&mut self, frame: &[u8], ended: bool) -> Option<(EndpointAddress, Sent)> {
        let destination = EndpointAddress::raw(u16::from_le_bytes([frame[4], frame[5]]));
        assert_eq!(
            *self.destination.get_or_insert(destination),
            destination,
            "the frames of a transmission went to different destinations"
        );
        let kind = self.kind(frame);
        let sent = match kind.unwrap_or_else(|| panic!("unexpected frame {frame:02X?}")) {
            Frame::LinkStatusRequest => {
                assert_eq!(
                    self.frames, 0,
                    "a link status request interrupted a fragment"
                );
                assert!(ended, "a link status request didn't end its transmission");
                Sent::LinkStatusRequest
            }
            Frame::Segment { fir, fin, data } => {
                assert_eq!(fir, self.frames == 0, "FIR isn't on the first frame alone");
                assert_eq!(ended, fin, "FIN disagrees with the end of the transmission");
                self.frames = self.frames.saturating_add(1);
                assert!(
                    self.frames <= self.most,
                    "a transmission took more than {} frames",
                    self.most
                );
                self.fragment.extend(data);
                if !ended {
                    return None;
                }
                Sent::Fragment(core::mem::take(&mut self.fragment))
            }
        };
        self.destination = None;
        self.frames = 0;
        Some((destination, sent))
    }

    /// What `frame` is, or `None` if it's neither the role's link status request nor its
    /// unconfirmed user data
    fn kind(&self, frame: &[u8]) -> Option<Frame> {
        let control = frame[3];
        if frame.len() == LINK_HEADER_LENGTH && control == self.link_status {
            return Some(Frame::LinkStatusRequest);
        }
        if control != self.user_data {
            return None;
        }
        let (header, data) = test_data::user_data(frame)?;
        Some(Frame::Segment {
            fir: header.fir,
            fin: header.fin,
            data,
        })
    }
}

/// Run one row of a table-driven test, naming the row if it fails
///
/// The panic hook has already reported the failure and where it happened, so this only adds which
/// row it was.
pub(crate) fn named_case<N: Display, T, F: FnOnce() -> T>(name: N, row: F) -> T {
    match std::panic::catch_unwind(AssertUnwindSafe(row)) {
        Ok(output) => output,
        Err(_) => panic!("case {name} failed"),
    }
}

/// Run a test on a current-thread runtime with the clock paused, under a [`watchdog`]
pub(crate) fn run_paused<T>(test: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap()
        .block_on(watchdog(test))
}

/// Settles a [`watchdog`] or a [`WallClockBound`] when the test finishes, panics or is dropped, so
/// its thread can't abort the process afterwards, then wakes the thread by dropping the sender
struct Finished {
    settled: Arc<AtomicBool>,
    _wake: std::sync::mpsc::Sender<()>,
}

impl Drop for Finished {
    fn drop(&mut self) {
        self.settled.store(true, Ordering::SeqCst);
    }
}

struct TimedListener<T>(mpsc::UnboundedSender<(Instant, T)>);

impl<T: Send + Sync> Listener<T> for TimedListener<T> {
    fn update(&mut self, value: T) -> MaybeAsync<()> {
        // the test may have finished and dropped the receiver
        drop(self.0.send((Instant::now(), value)));
        MaybeAsync::ready(())
    }
}

/// The states reported to a listener, each with the time since the timeline was created
///
/// Waits have no timeout: with the clock paused, a pending timer makes the clock jump ahead
/// whenever every task is waiting, including on I/O.
pub(crate) struct Timeline<T> {
    start: Instant,
    states: mpsc::UnboundedReceiver<(Instant, T)>,
}

impl<T: Debug + PartialEq + Send + Sync + 'static> Timeline<T> {
    pub(crate) fn new() -> (Box<dyn Listener<T>>, Self) {
        let (tx, rx) = mpsc::unbounded_channel();
        let timeline = Self {
            start: Instant::now(),
            states: rx,
        };
        (Box::new(TimedListener(tx)), timeline)
    }

    /// The next state, and when it was reported
    pub(crate) async fn next(&mut self) -> (Duration, T) {
        let (time, state) = self.states.recv().await.expect("the listener was dropped");
        (time.duration_since(self.start), state)
    }

    /// Expect the next state to be `state`, reported at `at`
    pub(crate) async fn expect(&mut self, at: Duration, state: T) {
        assert_eq!(self.next().await, (at, state));
    }

    /// Expect the next state to be `state` reported at any time, and return the time
    pub(crate) async fn expect_state(&mut self, state: T) -> Duration {
        let (at, next) = self.next().await;
        assert_eq!(next, state);
        at
    }

    /// Check that no state was reported since the last one
    pub(crate) fn assert_quiet(&mut self) {
        let next = self.states.try_recv().ok();
        assert_eq!(next.map(|(_, state)| state), None);
    }

    /// The time since the timeline was created
    pub(crate) fn now(&self) -> Duration {
        self.start.elapsed()
    }
}

/// Put `new` before the item at `index`, like `Vec::splice(index..index, new)`
pub(crate) fn insert_at<T>(items: &mut Vec<T>, index: usize, new: impl IntoIterator<Item = T>) {
    assert!(index <= items.len(), "index {index} is past the end");
    let mut old = core::mem::take(items).into_iter();
    items.extend(old.by_ref().take(index));
    items.extend(new);
    items.extend(old);
}

/// Remove and return the item at `index`, like `Vec::remove`
pub(crate) fn remove_at<T>(items: &mut Vec<T>, index: usize) -> T {
    let mut old = core::mem::take(items).into_iter();
    items.extend(old.by_ref().take(index));
    let removed = old.next().expect("index is in range");
    items.extend(old);
    removed
}

mod tests {
    use super::*;

    // catches a collector that takes any frame without data for a link status request, so a core
    // writing an ACK where it should request link status would pass
    #[test]
    fn only_the_role_s_link_status_request_is_one() {
        let outstation = FrameCollector::new(
            LinkRole::Outstation {
                self_address: false,
            },
            1,
        );
        let master = FrameCollector::new(LinkRole::Master, 1);

        assert_eq!(outstation.kind(&ACK_FROM_OUTSTATION), None);
        assert_eq!(outstation.kind(&MASTER_REQUEST), None);
        assert_eq!(
            outstation.kind(&OUTSTATION_REQUEST),
            Some(Frame::LinkStatusRequest)
        );
        assert_eq!(master.kind(&OUTSTATION_REQUEST), None);
        assert_eq!(master.kind(&MASTER_REQUEST), Some(Frame::LinkStatusRequest));
    }
}
