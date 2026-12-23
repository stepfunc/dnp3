// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Test support for the drivers' tests: link frames and the byte constants of common ones, null
//! applications and configurations, outstations built and spawned with them, the TLS
//! configurations of the test certificates, the wall-clock watchdog of an async test and the bound
//! of a synchronous one, the paused runtime, timelines of the states a listener reports, polling a
//! future once, and table rows that name themselves when they fail
//!
//! It uses only the public API of `dnp3-core`, whose own test fixtures are private to it.

use std::fmt::Debug;
use std::future::Future;
use std::io::Write;
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use tokio::io::{AsyncReadExt, DuplexStream};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::app::{Listener, MaybeAsync};
use crate::link::EndpointAddress;
use crate::master::{
    AssociationConfig, Classes, EventClasses, MasterApplication, NoReader, ReadHandler,
};
use crate::outstation::database::{Database, DatabaseConfig, EventBufferConfig};
use crate::outstation::{
    OutstationApplication, OutstationBuilder, OutstationChannel, OutstationChannelConfig,
    OutstationConfig, OutstationHandle, OutstationTask,
};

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

/// The length of a link header, a frame without data
pub(crate) const LINK_HEADER_LENGTH: usize = 10;
/// The most application data a link frame carries, after its transport header
pub(crate) const MAX_APP_BYTES_PER_FRAME: usize = 249;
/// The longest link frame
pub(crate) const MAX_LINK_FRAME_LENGTH: usize = 292;

/// The link control byte of unconfirmed user data from a master (DIR set)
pub(crate) const MASTER_USER_DATA: u8 = 0xC4;
/// The link control byte of unconfirmed user data from an outstation
pub(crate) const OUTSTATION_USER_DATA: u8 = 0x44;

/// A link frame with `control` from `source` to `destination` carrying `body`, its CRCs included
pub(crate) fn link_frame(control: u8, destination: u16, source: u16, body: &[u8]) -> Vec<u8> {
    let length = body
        .len()
        .checked_add(5)
        .and_then(|x| u8::try_from(x).ok())
        .expect("a body of a frame");
    let [dest_0, dest_1] = destination.to_le_bytes();
    let [src_0, src_1] = source.to_le_bytes();
    let mut frame = vec![0x05, 0x64, length, control, dest_0, dest_1, src_0, src_1];
    let header_crc = crc(&frame);
    frame.extend(header_crc.to_le_bytes());
    let (blocks, rest) = body.as_chunks::<16>();
    for block in blocks
        .iter()
        .map(|x| x.as_slice())
        .chain((!rest.is_empty()).then_some(rest))
    {
        frame.extend_from_slice(block);
        frame.extend(crc(block).to_le_bytes());
    }
    frame
}

/// The transport header of a segment
pub(crate) fn transport_header(fir: bool, fin: bool, seq: u8) -> u8 {
    u8::from(fin) << 7 | u8::from(fir) << 6 | (seq & 0x3F)
}

/// A frame of unconfirmed user data with `control` from `source` to `destination` carrying one
/// transport segment
pub(crate) fn segment_frame(
    control: u8,
    destination: u16,
    source: u16,
    transport: u8,
    data: &[u8],
) -> Vec<u8> {
    let mut body = vec![transport];
    body.extend_from_slice(data);
    link_frame(control, destination, source, &body)
}

/// The transport header and the data of the segment a frame carries, without the link header and
/// the CRCs, or `None` for a frame without data
pub(crate) fn user_data(frame: &[u8]) -> Option<(u8, Vec<u8>)> {
    let body = frame.get(LINK_HEADER_LENGTH..)?;
    let (blocks, rest) = body.as_chunks::<18>();
    let mut data = blocks
        .iter()
        .map(|x| x.as_slice())
        .chain((!rest.is_empty()).then_some(rest))
        .flat_map(|block| &block[..block.len().saturating_sub(2)])
        .copied();
    let header = data.next()?;
    Some((header, data.collect()))
}

/// The DNP3 CRC of `bytes`
fn crc(bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for byte in bytes {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xA6BC
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A master application that ignores every callback
pub(crate) struct NullHandler;

impl ReadHandler for NullHandler {}

impl MasterApplication for NullHandler {
    type RequestReader = NoReader;
    type FileReader = NoReader;
}

pub(crate) fn null() -> NullHandler {
    NullHandler
}

/// An association configuration with no startup integrity poll, no unsolicited setup and no
/// automatic scans, so tests see only the requests they make
pub(crate) fn quiet() -> AssociationConfig {
    AssociationConfig::default()
        .disable_unsol_classes(EventClasses::none())
        .enable_unsol_classes(EventClasses::none())
        .startup_integrity_classes(Classes::none())
        .auto_time_sync(None)
        .keep_alive(None)
        .auto_integrity_scan_on_buffer_overflow(false)
        .event_scan_on_events_available(EventClasses::none())
}

/// An outstation application that keeps every default
pub(crate) struct NullApplication;
impl OutstationApplication for NullApplication {}

/// The configuration of outstation `outstation` answering master `master`, with unsolicited
/// responses on: the null unsolicited response is the first thing a running session sends
pub(crate) fn outstation_config(outstation: u16, master: u16) -> OutstationConfig {
    OutstationConfig::new(EndpointAddress::try_new(outstation).unwrap())
        .master_address(EndpointAddress::try_new(master).unwrap())
        .support_unsolicited(true)
}

/// the link header of unconfirmed user data from outstation 1024 to master 1 holding 5 bytes
pub(crate) const NULL_UNSOLICITED_HEADER: [u8; 10] =
    [0x05, 0x64, 0x0A, 0x44, 0x01, 0x00, 0x00, 0x04, 0x67, 0x88];

/// A channel of the one outstation `config` describes, with an empty database that buffers no
/// events and handlers that do nothing: its builder, the channel and the outstation's handle
pub(crate) fn outstation_builder(
    config: OutstationConfig,
) -> (
    OutstationBuilder<NullApplication>,
    OutstationChannel,
    OutstationHandle,
) {
    single_outstation(config, NullApplication)
}

/// A channel of the one outstation `config` describes, with an empty database that buffers no
/// events and `application`: its builder, the channel and the outstation's handle
pub(crate) fn single_outstation<A: OutstationApplication>(
    config: OutstationConfig,
    application: A,
) -> (OutstationBuilder<A>, OutstationChannel, OutstationHandle) {
    let (mut builder, channel) = OutstationBuilder::new(OutstationChannelConfig::default());
    let database = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(0)));
    let handle = builder
        .add_outstation(config, database, application)
        .unwrap();
    (builder, channel, handle)
}

/// Spawn `task`, whose handlers do nothing
pub(crate) fn spawn_null_outstation(task: OutstationTask<NullApplication>) {
    tokio::spawn(task.run());
}

/// The self-signed certificates in `certs/self_signed`: the client (master, or outstation client)
/// holds entity1's key and expects entity2's certificate, and the server the reverse
#[cfg(feature = "tls")]
pub(crate) mod tls {
    use std::net::Ipv4Addr;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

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

/// Read what `peer` has received, and return whether the other side has closed the connection. It
/// doesn't wait, so a callback can look
pub(crate) fn sees_close(peer: &Mutex<DuplexStream>) -> bool {
    let mut peer = peer.lock().unwrap();
    let mut buffer = [0; 1024];
    loop {
        match poll_once(pin!(peer.read(&mut buffer))) {
            Poll::Ready(Ok(0)) => return true,
            Poll::Ready(read) => assert_ne!(read.unwrap(), 0),
            Poll::Pending => return false,
        }
    }
}

/// The longest delay that can be added to `now`, found by binary search since the latest instant
/// depends on the platform and on when the clock started
pub(crate) fn longest_delay_from(now: Instant) -> Duration {
    let secs = largest_fitting(u64::MAX, |s| {
        now.checked_add(Duration::from_secs(s)).is_some()
    });
    let whole = Duration::from_secs(secs);
    let nanos = largest_fitting(1_000_000_000, |n| {
        now.checked_add(whole.saturating_add(Duration::from_nanos(n)))
            .is_some()
    });
    whole.saturating_add(Duration::from_nanos(nanos))
}

/// The largest value below `limit` that `fits`, given that 0 fits and `limit` doesn't
fn largest_fitting<F: Fn(u64) -> bool>(limit: u64, fits: F) -> u64 {
    let (mut low, mut high) = (0, limit);
    while high.saturating_sub(low) > 1 {
        let mid = low.midpoint(high);
        if fits(mid) {
            low = mid;
        } else {
            high = mid;
        }
    }
    low
}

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

/// How long a test may run in wall-clock time before [`watchdog`] fails it, or a [`WallClockBound`]
/// aborts it
const WATCHDOG: Duration = Duration::from_secs(30);

/// How long a test may take to fail after [`WATCHDOG`] expires before the process is aborted
const ABORT_GRACE: Duration = Duration::from_secs(5);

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
