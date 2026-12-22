// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Test support shared across the crate: the configuration every property runs with
//! ([`proptest_config`]), the wall-clock bound of a synchronous test ([`WallClockBound`]), the poll
//! budget of a synchronous core harness ([`Progress`]), how it gives a core's reads their bytes
//! ([`feed`]) and collects what the core sends ([`FrameCollector`], [`Sent`]), table rows that name
//! themselves when they fail ([`named_case`]), polling a future once, link frames, outstation
//! configurations, and the selection of a READ's headers without the outstation's header limit
//! ([`select_read`])

use alloc::sync::Arc;
use core::fmt::{Debug, Display};
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};
use core::time::Duration;
use std::io::Write;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};

use scursor::WriteCursor;

use crate::app::parse::parser::HeaderCollection;
use crate::app::Iin2;
use crate::driver::token::{Action, Core, Input, Read};
use crate::driver::PhysAddr;
use crate::link::constant::{LINK_HEADER_LENGTH, MAX_APP_BYTES_PER_FRAME, MAX_LINK_FRAME_LENGTH};
use crate::link::{test_data, EndpointAddress, LinkRole};
use crate::master::completion::Completions;
use crate::master::{self, Master, MasterApplication};
use crate::outstation::database::read::{DeviceValues, ReadHeaders};
use crate::outstation::database::{Database, DatabaseAccess};
use crate::outstation::read_log::Tracing;
use crate::outstation::{self, Outstation, OutstationApplication};
use crate::transport::sequence::Sequence;
use crate::transport::writer::{format_segment, Position};
use crate::util::clock::{MonotonicTime, Now};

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

/// What a synchronous core harness recorded its core transmitting: an application fragment, or a
/// link status request
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Sent {
    Fragment(Vec<u8>),
    LinkStatusRequest,
}

/// An outstation application that keeps every default
pub(crate) struct NullApplication;
impl OutstationApplication for NullApplication {}

/// The configuration of a property that runs `cases` cases
///
/// Every `proptest!` block in the crate uses this, so the number a property passes is its budget
/// (unless `PROPTEST_CASES` is set, which proptest applies to every property).
///
/// Ordinary runs keep proptest's failure persistence: a failing property saves its seed under
/// `dnp3-core/proptest-regressions/` (never committed), and later runs replay that seed before any
/// new case until the file is deleted. A failure a property finds becomes an example test.
///
/// Setting proptest's `PROPTEST_DISABLE_FAILURE_PERSISTENCE` (to any value) turns persistence off:
/// saved seeds are neither replayed nor written. Runs that measure a property, such as counting how
/// often it reaches a case or whether it catches a mutation, set it and leave `PROPTEST_CASES`
/// unset, because a saved seed, perhaps found under another mutation, would otherwise be replayed
/// before any new case and make the property look stronger than it is.
///
/// ```text
/// PROPTEST_DISABLE_FAILURE_PERSISTENCE=1 cargo test -p dnp3-core --lib -- <property>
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

/// How long a test may run in wall-clock time before a [`WallClockBound`] aborts it
const WATCHDOG: Duration = Duration::from_secs(30);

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

    /// Whether a core polled at `now` that returned `deadline` waits: an I/O loop sleeping until a
    /// deadline already due wakes at once and polls again, so the step must too, within this
    /// budget
    pub(crate) fn waits(deadline: Option<MonotonicTime>, now: MonotonicTime) -> bool {
        deadline.is_none_or(|due| due > now)
    }
}

/// A master's or outstation's session, to the helpers that poll either
pub(crate) trait PollSession<C: Core> {
    /// The session's `poll`
    fn poll(&mut self, now: Now) -> Action<'_, C>;
}

impl<A: MasterApplication, S: Completions> PollSession<Master<A, S>> for master::Session<'_, A, S> {
    fn poll(&mut self, now: Now) -> Action<'_, Master<A, S>> {
        master::Session::poll(self, now)
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> PollSession<Outstation<A, D>>
    for outstation::Session<'_, A, D>
{
    fn poll(&mut self, now: Now) -> Action<'_, Outstation<A, D>> {
        outstation::Session::poll(self, now)
    }
}

/// Whether `frame`, which a core offered to write, is a link-layer reply: a frame without user
/// data from a secondary station, whose control field has PRM clear. What a core initiates comes
/// from a primary station.
pub(crate) fn is_reply(frame: &[u8]) -> bool {
    frame.len() == LINK_HEADER_LENGTH && frame[3] & 0x40 == 0
}

/// Copy into the space `read` lends as many of `bytes` as fit, and report them read from
/// `source`. Returns how many were read
pub(crate) fn fill<C: Core>(mut read: Read<'_, C>, bytes: &[u8], source: PhysAddr) -> usize {
    let count = read
        .space()
        .iter_mut()
        .zip(bytes)
        .map(|(dest, src)| *dest = *src)
        .count();
    read.received(count, source);
    count
}

/// Poll `session` at `now`, giving its reads `bytes` from `source`, as many at a time as it lends
/// space for, until it has input, which it returns, or asks for fresh bytes with all of them
/// read. Fails if the core has anything to write, a link-layer reply included, closes the
/// session, or has input before it read every byte
pub(crate) fn feed<'a, C: Core, S: PollSession<C>>(
    session: &'a mut S,
    now: Now,
    mut bytes: &[u8],
    source: PhysAddr,
) -> Option<Input<'a, C>> {
    while let Action::Wait { read, .. } = session.poll(now) {
        if bytes.is_empty() {
            return None;
        }
        let count = fill(read, bytes, source);
        bytes = bytes.get(count..).unwrap_or_default();
    }
    assert_eq!(
        bytes, [0u8; 0],
        "the core stopped reading before every byte"
    );
    // dropping what ended the reads changed nothing, so the core offers it again
    match session.poll(now) {
        Action::Input { input, .. } => Some(input),
        action => panic!("the bytes gave the core something other than input: {action:?}"),
    }
}

/// Collects the frames a synchronous core harness has its core write into what each transmission
/// carries: an application fragment, or a link status request
///
/// Each frame must be the role's unconfirmed user data or its link status request, and go where
/// the frames before it in the transmission went. Only the first segment of a fragment carries FIR,
/// and only the last carries FIN, which must agree with whether `commit` ended the transmission.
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
            LinkRole::Outstation => 0x00,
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

/// Settles a [`WallClockBound`] when the test finishes, panics or is dropped, so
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
        let outstation = FrameCollector::new(LinkRole::Outstation, 1);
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

/// Select every header of a READ that READ supports, with no header limit, returning the IIN2
/// bits of the headers it can't select and of those READ doesn't support
///
/// The internal indications and time it selects are the defaults. The outstation selects a READ
/// from its header queue instead, which has the header limit.
pub(crate) fn select_read(db: &mut Database, headers: &HeaderCollection) -> Iin2 {
    let mut read = ReadHeaders::new(headers);
    let supported = read.by_ref().map(|(header, _read_with)| header);
    let selected = db.select_read(supported, DeviceValues::default());
    selected | read.finish::<Tracing>()
}

/// The link frames that carry `fragment` from `source` in `role` to `destination`, as unconfirmed
/// user data numbered from `seq`, as a peer sends them
pub(crate) fn fragment_frames(
    role: LinkRole,
    source: EndpointAddress,
    destination: EndpointAddress,
    seq: &mut Sequence,
    fragment: &[u8],
) -> Vec<u8> {
    let mut segments: Vec<&[u8]> =
        crate::util::chunks::<_, MAX_APP_BYTES_PER_FRAME>(fragment).collect();
    // an empty fragment still takes a segment
    if segments.is_empty() {
        segments.push(&[]);
    }
    let last = segments.len().saturating_sub(1);
    let mut frames = Vec::new();
    for (index, chunk) in segments.into_iter().enumerate() {
        let mut buffer = [0; MAX_LINK_FRAME_LENGTH];
        let mut cursor = WriteCursor::new(&mut buffer);
        let position = Position {
            first: index == 0,
            last: index == last,
        };
        let (_, data) =
            format_segment(role, source, destination, seq, position, chunk, &mut cursor).unwrap();
        frames.extend_from_slice(data.frame);
    }
    frames
}
