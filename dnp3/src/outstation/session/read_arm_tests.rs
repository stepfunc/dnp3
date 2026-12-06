// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Tests of the driver's read arm over the outstation: the link-layer replies it writes and the
//! input it yields when the driver drops it, or a token it returned, at any point; how a reply goes
//! on the wire ahead of what the core transmits; and what the driver does with what the arm yields.

use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use dnp3_core::driver::{Input, LinkIdentity, MonotonicTime, Now, Output, ReadStep, ReceiveConfig};
use dnp3_core::outstation::database::{DatabaseOwner, PreparedDatabase};
use dnp3_core::outstation::Outstation;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use super::task::{OutstationSetup, OutstationTask};
use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::app::{BufferSize, Period, Timeout};
use crate::decode::{DecodeLevel, PhysDecodeLevel};
use crate::link::{EndpointAddress, LinkErrorMode, LinkReadMode};
use crate::outstation::database::{
    Add, BinaryInputConfig, DatabaseAccess, DatabaseConfig, EventBufferConfig, EventClass, Update,
    UpdateOptions,
};
use crate::outstation::{OutstationApplication, OutstationConfig, OutstationHandle, RestartDelay};
use crate::phys::{PhysAddr, PhysLayer, WriteProgress};
use crate::session::io::read_arm;
use crate::udp::OutstationUdpConfig;
use crate::util::lifecycle::{Enabled, RunError};
use crate::util::test_support::{
    link_frame, outstation_builder, outstation_config, poll_once, spawn_null_outstation,
    transport_header, user_data, watchdog, NullApplication,
};

const OUTSTATION: u16 = 10;
const MASTER: u16 = 1;

/// The link address `value`, which isn't a special one
fn address(value: u16) -> EndpointAddress {
    EndpointAddress::try_new(value).unwrap()
}

// link control fields without the DIR bit: the function code with the PRM bit, and the FCB and
// FCV bits where named
const UNCONFIRMED_USER_DATA: u8 = 0x44;
const CONFIRMED_USER_DATA: u8 = 0x53;
const RESET_LINK_STATES: u8 = 0x40;
const REQUEST_LINK_STATUS: u8 = 0x49;
const ACK: u8 = 0x00;
const LINK_STATUS: u8 = 0x0B;
const FCB: u8 = 0x20;

/// DELAY_MEASURE with sequence 0, short enough for its frame to fit the smallest duplex the tests
/// use, and the response to it, with IIN1.7 (device restart) and a delay of 0 ms
const REQUEST: [u8; 2] = [0xC0, 0x17];
const RESPONSE: [u8; 10] = [0xC0, 0x81, 0x80, 0x00, 52, 2, 0x07, 0x01, 0x00, 0x00];

/// the length of a link header, a frame without data
const LINK_HEADER_LENGTH: usize = 10;
/// the most application bytes one frame carries, and the longest frame
const MAX_APP_BYTES_PER_FRAME: usize = 249;
const MAX_LINK_FRAME_LENGTH: usize = 292;
/// an ACK from link address 1 to 1024, which the outstation ignores
const ACK_TO_ANOTHER: [u8; 10] = [0x05, 0x64, 0x05, 0x00, 0x00, 0x04, 0x01, 0x00, 0x19, 0xA6];

/// A frame from the master without user data
fn from_master(control: u8) -> Vec<u8> {
    link_frame(0x80 | control, OUTSTATION, MASTER, &[])
}

/// A frame from the master carrying one segment of a fragment
fn segment(control: u8, fir: bool, fin: bool, seq: u8, data: &[u8]) -> Vec<u8> {
    let mut body = vec![transport_header(fir, fin, seq)];
    body.extend_from_slice(data);
    link_frame(0x80 | control, OUTSTATION, MASTER, &body)
}

/// Confirmed user data whose FCB is `fcb`, carrying `fragment` in one segment
fn confirmed(fcb: bool, fragment: &[u8]) -> Vec<u8> {
    let control = if fcb {
        CONFIRMED_USER_DATA | FCB
    } else {
        CONFIRMED_USER_DATA
    };
    segment(control, true, true, 0, fragment)
}

/// A link-layer reply from the outstation to the master
fn reply(control: u8) -> Vec<u8> {
    link_frame(control, MASTER, OUTSTATION, &[])
}

/// `elapsed` after the core started, as the core sees it
fn at(elapsed: Duration) -> Now {
    Now::new(MonotonicTime::from_elapsed(elapsed), None)
}

fn base_config() -> OutstationConfig {
    OutstationConfig::new(address(OUTSTATION), address(MASTER))
        .unsolicited(false)
        .keep_alive(None)
        .confirm_timeout(Timeout::from_secs(5).unwrap())
}

/// How the cores read: a stream, or a UDP socket, with the test link configuration
const STREAM: ReceiveConfig = ReceiveConfig::stream(LinkErrorMode::Close);
const UDP: ReceiveConfig = ReceiveConfig::udp(LinkErrorMode::Close, LinkReadMode::Stream);

fn new_core(
    config: &OutstationConfig,
    receive: ReceiveConfig,
    remote: PhysAddr,
) -> Outstation<NullApplication, DatabaseOwner> {
    let mut db = DatabaseOwner::new(DatabaseConfig::new(EventBufferConfig::all_types(10)));
    db.with_database(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    });
    Outstation::new(
        config,
        receive,
        remote,
        PreparedDatabase::new(db),
        NullApplication,
        MonotonicTime::from_elapsed(Duration::ZERO),
    )
}

/// The transport header and data of every frame of the transmission the core offers at `now`,
/// written at `now`, with the destination of each
fn transmission(
    core: &mut Outstation<NullApplication, DatabaseOwner>,
    now: Now,
) -> Vec<(Vec<u8>, PhysAddr)> {
    let mut frames = Vec::new();
    let Output::Transmit { tx, .. } = core.poll(now) else {
        panic!("expected a transmission");
    };
    let mut next = Some(tx);
    while let Some(tx) = next {
        let chunk = tx.bytes();
        frames.push((chunk.bytes().to_vec(), chunk.destination()));
        next = tx.next(now);
    }
    frames
}

/// The fragment the core transmits next at `now`, in a single frame
fn response(core: &mut Outstation<NullApplication, DatabaseOwner>, now: Now) -> Vec<u8> {
    let frames = transmission(core, now);
    assert_eq!(frames.len(), 1);
    let (header, data) = user_data(&frames[0].0).expect("a response");
    // FIR and FIN
    assert_eq!(header & 0xC0, 0xC0);
    data
}

/// Feed `bytes` from `source` to the core's read arm while it holds nothing, without stepping
/// past the read
fn buffer(
    core: &mut Outstation<NullApplication, DatabaseOwner>,
    now: Now,
    bytes: &[u8],
    source: PhysAddr,
) {
    let Output::Wait { read, .. } = core.poll(now) else {
        panic!("expected the read arm");
    };
    let ReadStep::Read {
        read: mut space, ..
    } = read.step()
    else {
        panic!("expected a read");
    };
    let count = space
        .space()
        .iter_mut()
        .zip(bytes)
        .map(|(dest, src)| *dest = *src)
        .count();
    assert_eq!(count, bytes.len());
    drop(space.received(count, source));
}

/// A core whose link replies go to a peer that holds `capacity` unread bytes, and the frames it
/// reads come from that peer
struct ArmHarness {
    core: Outstation<NullApplication, DatabaseOwner>,
    io: PhysLayer,
    peer: DuplexStream,
    progress: WriteProgress,
    now: Now,
}

impl ArmHarness {
    fn new(capacity: usize) -> Self {
        let (io, peer) = tokio::io::duplex(capacity);
        Self {
            core: new_core(&base_config(), STREAM, PhysAddr::NONE),
            io: PhysLayer::duplex(io),
            peer,
            progress: WriteProgress::default(),
            now: at(Duration::ZERO),
        }
    }

    async fn send(&mut self, frame: &[u8]) {
        self.peer.write_all(frame).await.unwrap();
    }

    /// Poll the read arm once and drop it, returning true if it was still pending
    fn arm_and_cancel(&mut self) -> bool {
        let Output::Wait { read, .. } = self.core.poll(self.now) else {
            panic!("expected the read arm");
        };
        let arm = read_arm(
            &mut self.io,
            &mut self.progress,
            PhysDecodeLevel::Nothing,
            read,
        );
        poll_once(pin!(arm)).is_pending()
    }

    /// Run the read arm, handling the input it yields, or return false if it waits for more
    /// bytes instead
    async fn arm(&mut self) -> bool {
        let Output::Wait { read, .. } = self.core.poll(self.now) else {
            panic!("expected the read arm");
        };
        let arm = read_arm(
            &mut self.io,
            &mut self.progress,
            PhysDecodeLevel::Nothing,
            read,
        );
        match tokio::time::timeout(Duration::from_secs(1), arm).await {
            Ok(input) => {
                input.unwrap().handle(self.now).await;
                true
            }
            Err(_) => false,
        }
    }

    /// The next `len` bytes the core wrote
    async fn received(&mut self, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        self.peer.read_exact(&mut bytes).await.unwrap();
        bytes
    }

    fn nothing_more_received(&mut self) -> bool {
        let mut byte = [0];
        poll_once(pin!(self.peer.read(&mut byte))).is_pending()
    }

    /// The response the core transmits next
    fn response(&mut self) -> Vec<u8> {
        response(&mut self.core, self.now)
    }

    /// Reset the link with `resets` frames, whose ACKs the peer leaves unread, then cancel the
    /// read arm while the ACK to confirmed user data carrying a READ waits on the peer
    async fn cancel_ack(capacity: usize, resets: usize) -> Self {
        let mut h = Self::new(capacity);
        for _ in 0..resets {
            h.send(&from_master(RESET_LINK_STATES)).await;
            assert!(h.arm_and_cancel());
        }
        h.send(&confirmed(true, &REQUEST)).await;
        assert!(h.arm_and_cancel());
        h
    }
}

/// The peer's buffer holds `capacity` bytes, which the core fills with `resets` ACKs and what fits
/// of the ACK to the confirmed user data
async fn fragment_is_delivered_once_after_cancelling_its_ack(capacity: usize, resets: usize) {
    let mut h = ArmHarness::cancel_ack(capacity, resets).await;
    let acks = reply(ACK).repeat(resets.saturating_add(1));
    let (full, rest) = acks.split_at_checked(capacity).unwrap();

    assert_eq!(h.received(full.len()).await, full);
    assert!(h.arm().await);
    assert_eq!(h.received(rest.len()).await, rest);
    assert!(h.nothing_more_received());
    assert_eq!(h.response(), RESPONSE);
    assert!(!h.arm().await);
}

// catches an arm that hands over the input before its ACK is written, or that loses the ACK, or
// the input, when it's dropped before any of the ACK is written
#[tokio::test(start_paused = true)]
async fn fragment_is_delivered_once_after_cancelling_an_ack_with_nothing_written() {
    watchdog(fragment_is_delivered_once_after_cancelling_its_ack(20, 2)).await;
}

// catches an arm that writes a partly written ACK again from its start, or loses the input, when
// it's dropped in the middle of the ACK
#[tokio::test(start_paused = true)]
async fn fragment_is_delivered_once_after_cancelling_a_partly_written_ack() {
    watchdog(fragment_is_delivered_once_after_cancelling_its_ack(15, 1)).await;
}

// catches a repeated frame whose ACK was cancelled that the core takes for new user data and
// delivers again
#[tokio::test(start_paused = true)]
async fn repeat_of_a_frame_whose_ack_was_cancelled_is_acked_without_redelivery() {
    watchdog(async {
        let mut h = ArmHarness::cancel_ack(15, 1).await;
        // the master times out waiting for the ACK and repeats the frame
        h.send(&confirmed(true, &REQUEST)).await;
        let acks = reply(ACK).repeat(3);
        let (full, rest) = acks.split_at_checked(15).unwrap();

        assert_eq!(h.received(full.len()).await, full);
        assert!(h.arm().await);
        assert_eq!(h.response(), RESPONSE);
        assert!(!h.arm().await);
        assert_eq!(h.received(rest.len()).await, rest);
        assert!(h.nothing_more_received());
    })
    .await;
}

// catches a link status request between the segments of a fragment whose reply, cancelled, is
// lost or written again, or that is delivered more than once, or that ends the series
#[tokio::test(start_paused = true)]
async fn link_status_request_in_a_series_is_delivered_once_after_cancelling_its_reply() {
    watchdog(async {
        let mut h = ArmHarness::new(16);
        h.send(&from_master(RESET_LINK_STATES)).await;
        assert!(h.arm_and_cancel());
        h.send(&segment(
            UNCONFIRMED_USER_DATA,
            true,
            false,
            0,
            &REQUEST[..1],
        ))
        .await;
        assert!(h.arm_and_cancel());
        // the ACK leaves room for 6 bytes of the reply
        h.send(&from_master(REQUEST_LINK_STATUS)).await;
        assert!(h.arm_and_cancel());
        h.send(&segment(
            UNCONFIRMED_USER_DATA,
            false,
            true,
            1,
            &REQUEST[1..],
        ))
        .await;

        let replies = [reply(ACK), reply(LINK_STATUS)].concat();
        let (full, rest) = replies.split_at_checked(16).unwrap();
        assert_eq!(h.received(full.len()).await, full);
        // the link status request, which the core ignores
        assert!(h.arm().await);
        assert_eq!(h.received(rest.len()).await, rest);
        assert!(h.nothing_more_received());
        // the fragment the series carries
        assert!(h.arm().await);
        assert_eq!(h.response(), RESPONSE);
        assert!(!h.arm().await);
        assert!(h.nothing_more_received());
    })
    .await;
}

/// Feed `request` from the master at `source` to the core's read arm at `now`, and handle it
fn run_request(
    core: &mut Outstation<NullApplication, DatabaseOwner>,
    now: Now,
    source: PhysAddr,
    request: &[u8],
) {
    let frame = segment(UNCONFIRMED_USER_DATA, true, true, 0, request);
    let input = read_input(core, now, &frame, source).expect("the request");
    assert!(poll_once(pin!(input.handle(now))).is_ready());
}

/// Poll `core` at `now`, which must have nothing to send, and feed its read arm `bytes` read from
/// `source`, until it yields input or has read them all without any
fn read_input<'a>(
    core: &'a mut Outstation<NullApplication, DatabaseOwner>,
    now: Now,
    mut bytes: &[u8],
    source: PhysAddr,
) -> Option<Input<'a, Outstation<NullApplication, DatabaseOwner>>> {
    let Output::Wait { mut read, .. } = core.poll(now) else {
        panic!("the outstation had something to send before the bytes arrived");
    };
    loop {
        read = match read.step() {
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
            step => panic!("unexpected {step:?}"),
        };
    }
}

/// A core configured for unsolicited responses, receiving as `receive` says, whose remote is
/// `remote`, which had its null unsolicited response confirmed and unsolicited responses enabled by
/// the master at `remote`, and then sent binary input 0's event in an unsolicited response at
/// `now`, whose transport header and data it returns, and which waits for its confirm
fn awaiting_unsolicited_confirm(
    receive: ReceiveConfig,
    remote: PhysAddr,
    now: Now,
) -> (Outstation<NullApplication, DatabaseOwner>, (u8, Vec<u8>)) {
    let config = base_config().unsolicited(true);
    let mut core = new_core(&config, receive, remote);
    let master = remote;
    assert_eq!(response(&mut core, now), [0xF0, 0x82, 0x80, 0x00]);
    run_request(&mut core, now, master, &[0xD0, 0x00]);
    // ENABLE_UNSOLICITED for class 1
    run_request(&mut core, now, master, &[0xC0, 0x14, 60, 2, 0x06]);
    assert_eq!(response(&mut core, now), [0xC0, 0x81, 0x80, 0x00]);
    core.transaction(|db| {
        db.update(
            0,
            &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
    });
    let frames = transmission(&mut core, now);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].1, remote);
    let unsolicited = user_data(&frames[0].0).expect("a response");
    // UNSOLICITED_RESPONSE with sequence 1, waiting for its confirm
    assert_eq!(unsolicited.1[..2], [0xF1, 0x82]);
    (core, unsolicited)
}

/// DELAY_MEASURE with sequence 1, which the core answers while it waits for an unsolicited
/// confirm
const DELAY_MEASURE: [u8; 2] = [0xC1, 0x17];

// catches a reply that doesn't resume where it stopped when a `Transmit` offers it, or that the
// staged retry goes ahead of; a reply that takes a transport sequence number, or a retry that
// doesn't take the next one; a confirm timer armed when the reply, not the retry, is written; and an
// input lost, or delivered twice, when the reply that held it up finishes in a transmission
#[tokio::test(start_paused = true)]
async fn a_stalled_reply_goes_out_before_the_retry_it_held_up_and_its_input_after() {
    watchdog(async {
        let start = at(Duration::ZERO);
        let (mut core, unsolicited) = awaiting_unsolicited_confirm(STREAM, PhysAddr::NONE, start);
        let (io, mut peer) = tokio::io::duplex(15);
        let mut io = PhysLayer::duplex(io);
        let mut progress = WriteProgress::default();

        // the ACK to the confirmed request is cut short
        let frames = [
            from_master(RESET_LINK_STATES),
            confirmed(true, &DELAY_MEASURE),
        ]
        .concat();
        buffer(&mut core, start, &frames, PhysAddr::NONE);
        {
            let Output::Wait { read, .. } = core.poll(at(Duration::from_secs(1))) else {
                panic!("expected the read arm");
            };
            let arm = read_arm(&mut io, &mut progress, PhysDecodeLevel::Nothing, read);
            assert!(poll_once(pin!(arm)).is_pending());
        }
        let ack = reply(ACK);
        let mut received = [0; 15];
        peer.read_exact(&mut received).await.unwrap();
        assert_eq!(received, [&ack[..], &ack[..5]].concat()[..]);

        // the confirm times out, so the retry is staged behind the rest of the ACK
        let timeout = at(Duration::from_secs(5));
        let Output::Transmit { tx, .. } = core.poll(timeout) else {
            panic!("expected the reply");
        };
        let chunk = tx.bytes();
        let (written, read) = tokio::join!(
            io.write_frame(
                chunk.bytes(),
                chunk.destination(),
                &mut progress,
                PhysDecodeLevel::Nothing
            ),
            peer.read_exact(&mut received[..5])
        );
        written.unwrap();
        read.unwrap();
        assert_eq!(received[..5], ack[5..]);
        let tx = tx.next(timeout).expect("the retry after the reply");

        let retry = tx.bytes().bytes().to_vec();
        let (header, data) = user_data(&retry).expect("a response");
        assert_eq!(data, unsolicited.1);
        // FIR and FIN, and the next transport sequence number
        assert_eq!(
            header,
            transport_header(true, true, unsolicited.0.wrapping_add(1) & 0x3F)
        );
        let sent = at(Duration::from_secs(6));
        assert!(tx.next(sent).is_none());
        let Output::Wait { deadline, .. } = core.poll(sent) else {
            panic!("expected the confirm wait");
        };
        assert_eq!(
            deadline,
            Some(MonotonicTime::from_elapsed(Duration::from_secs(11)))
        );

        // then the request the ACK confirmed is handled, once
        {
            let Output::Wait { read, .. } = core.poll(sent) else {
                panic!("expected the read arm");
            };
            let input = read_arm(&mut io, &mut progress, PhysDecodeLevel::Nothing, read)
                .await
                .unwrap();
            input.handle(sent).await;
        }
        assert_eq!(response(&mut core, sent)[..2], [0xC1, 0x81]);
        let Output::Wait { read, .. } = core.poll(sent) else {
            panic!("expected the read arm");
        };
        let arm = read_arm(&mut io, &mut progress, PhysDecodeLevel::Nothing, read);
        assert!(poll_once(pin!(arm)).is_pending());
    })
    .await;
}

// catches an outstation that the UDP builder doesn't tell it reads a datagram socket, whose read
// space after an incomplete frame would be too short for a full-size datagram, which truncates it:
// the second request would be lost. The datagrams are those of the frame reader's test of a UDP
// socket with a stream parser, here through the task the builder makes
#[tokio::test]
async fn udp_outstation_with_a_stream_parser_reads_full_size_datagrams_after_part_of_a_frame() {
    watchdog(async {
        let master = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();

        // the smallest fragment size, which one frame carries
        let config = outstation_config(OUTSTATION, MASTER).rx_buffer_size(BufferSize::min());
        let any_port = "127.0.0.1:0".parse().unwrap();
        let udp = OutstationUdpConfig::new(any_port, master.local_addr().unwrap())
            .read_mode(LinkReadMode::Stream);
        let (_handle, task) = outstation_builder(config).udp(udp);
        spawn_null_outstation(task);
        // the null unsolicited response, sent once the socket is bound, says where it's bound
        let mut buffer = [0; MAX_LINK_FRAME_LENGTH];
        let (count, local) = master.recv_from(&mut buffer).await.unwrap();
        let (_, null_unsolicited) = user_data(&buffer[..count]).unwrap();
        assert_eq!(null_unsolicited[1], 0x82);

        // two requests that each fill a frame, whose objects the outstation can't parse, so it
        // answers each with its sequence and an error
        let request = |seq: u8, fill: u8| {
            let mut request = vec![0xC0 | seq, 0x17];
            request.resize(MAX_APP_BYTES_PER_FRAME, fill);
            segment(UNCONFIRMED_USER_DATA, true, true, 0, &request)
        };
        let first = request(1, 0xAA);
        let second = request(2, 0xBB);
        let (first_start, first_end) = first.split_at_checked(283).unwrap();
        let (second_start, second_end) = second.split_at_checked(283).unwrap();
        // the outstation ignores the ACKs; the first one is what would leave the space short
        let datagrams = [
            [&ACK_TO_ANOTHER[..], first_start].concat(),
            [first_end, second_start].concat(),
            [second_end, &ACK_TO_ANOTHER[..]].concat(),
        ];
        assert_eq!(datagrams[1].len(), MAX_LINK_FRAME_LENGTH);
        for datagram in datagrams {
            master.send_to(&datagram, local).await.unwrap();
        }

        for seq in [0xC1, 0xC2] {
            let (count, _) = master.recv_from(&mut buffer).await.unwrap();
            let (_, response) = user_data(&buffer[..count]).unwrap();
            assert_eq!(response[..2], [seq, 0x81]);
        }
    })
    .await;
}

// ---------- the driver ----------

/// Counts its cold restarts
#[derive(Clone, Default)]
struct CountsRestarts(Arc<AtomicUsize>);

impl OutstationApplication for CountsRestarts {
    async fn cold_restart(&mut self) -> Option<RestartDelay> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Some(RestartDelay::Seconds(1))
    }
}

fn new_task<A: OutstationApplication>(
    unsolicited: bool,
    application: A,
) -> (OutstationTask<A>, OutstationHandle) {
    let config = OutstationConfig::new(address(OUTSTATION), address(MASTER))
        .unsolicited(unsolicited)
        .keep_alive(None);
    let database = DatabaseOwner::new(DatabaseConfig::new(EventBufferConfig::all_types(5)));
    let (setup, handle) = OutstationSetup::new(config, database, DecodeLevel::nothing());
    let task = OutstationTask::with_transport(
        Enabled::Yes,
        ReceiveConfig::stream(LinkErrorMode::Close),
        PhysAddr::NONE,
        setup,
        application,
    );
    (task, handle)
}

// catches a reset on replacement that keeps the core's reply, which the new connection would get
// before its own first frame (the write progress is new, so the whole ACK), or that keeps the input
// the reply held up, which the new connection would deliver: here a cold restart
#[tokio::test(start_paused = true)]
async fn a_replacement_drops_a_half_written_ack_and_the_input_it_held_up() {
    watchdog(async {
        let restarts = CountsRestarts::default();
        let (mut task, _handle) = new_task(true, restarts.clone());

        let (stream, mut peer) = tokio::io::duplex(15);
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let driver = tokio::spawn(async move {
            let mut phys = PhysLayer::duplex(stream);
            let res = task.run_until(&mut phys, None, cancel_rx).await;
            (task, res)
        });

        // the null unsolicited response, then COLD_RESTART in confirmed user data, whose ACK fits
        // only in part, unread
        let mut null_unsolicited = [0; 17];
        peer.read_exact(&mut null_unsolicited).await.unwrap();
        peer.write_all(&from_master(RESET_LINK_STATES))
            .await
            .unwrap();
        peer.write_all(&confirmed(true, &[0xC1, 0x0D]))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!driver.is_finished());

        cancel_tx.send(()).unwrap();
        let (mut task, res) = driver.await.unwrap();
        assert_eq!(res, Ok(Ok(())));

        let (stream, mut peer) = tokio::io::duplex(64);
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let driver = tokio::spawn(async move {
            let mut phys = PhysLayer::duplex(stream);
            task.run_until(&mut phys, None, cancel_rx).await
        });
        let mut first = [0; 17];
        peer.read_exact(&mut first).await.unwrap();
        // the null unsolicited response again, as the master never confirmed it
        assert_eq!(first[..10], null_unsolicited[..10]);
        assert_eq!(user_data(&first).unwrap().1[1..], [0x82, 0x80, 0x00]);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(restarts.0.load(Ordering::Relaxed), 0);

        cancel_tx.send(()).unwrap();
        assert_eq!(driver.await.unwrap(), Ok(Ok(())));
    })
    .await;
}

/// The next link frame `peer` receives
async fn read_frame(peer: &mut DuplexStream) -> Vec<u8> {
    let mut frame = vec![0; LINK_HEADER_LENGTH];
    peer.read_exact(&mut frame).await.unwrap();
    // the length counts 5 bytes of the header, and each block of 16 data bytes has a 2-byte CRC
    let mut data = usize::from(frame[2]).checked_sub(5).unwrap();
    while data > 0 {
        let block = data.min(16);
        let mut rest = vec![0; block.checked_add(2).unwrap()];
        peer.read_exact(&mut rest).await.unwrap();
        frame.extend(rest);
        data = data.saturating_sub(block);
    }
    frame
}

// catches a driver whose read arm and transmissions don't share the connection's write progress,
// such as one that gives each wait a fresh one: the ACK the peer took part of before the confirm
// timed out would go out again from its start, ahead of the retry
#[tokio::test(start_paused = true)]
async fn an_ack_cut_short_by_a_confirm_timeout_resumes_ahead_of_the_retry_and_the_response() {
    watchdog(async {
        let (mut task, handle) = new_task(true, NullApplication);
        handle.transaction(|db| {
            db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        });
        let (stream, mut peer) = tokio::io::duplex(15);
        let _driver = tokio::spawn(async move {
            let mut phys = PhysLayer::duplex(stream);
            task.run(&mut phys, None).await
        });

        // the null unsolicited response, confirmed, then unsolicited responses enabled for class 1
        read_frame(&mut peer).await;
        let confirm = segment(UNCONFIRMED_USER_DATA, true, true, 0, &[0xD0, 0x00]);
        peer.write_all(&confirm).await.unwrap();
        let enable = [0xC0, 0x14, 60, 2, 0x06];
        peer.write_all(&segment(UNCONFIRMED_USER_DATA, true, true, 1, &enable))
            .await
            .unwrap();
        let response = user_data(&read_frame(&mut peer).await).unwrap();
        assert_eq!(response.1, [0xC0, 0x81, 0x80, 0x00]);
        // binary input 0's event in an unsolicited response, which the peer doesn't confirm
        handle.transaction(|db| {
            db.update(
                0,
                &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
                UpdateOptions::default(),
            );
        });
        let unsolicited = user_data(&read_frame(&mut peer).await).unwrap();
        assert_eq!(unsolicited.1[..2], [0xF1, 0x82]);

        // the ACK to the confirmed request fits only in part, and the peer reads nothing more
        // until the confirm has timed out and the retry is due
        let frames = [
            from_master(RESET_LINK_STATES),
            confirmed(true, &DELAY_MEASURE),
        ]
        .concat();
        peer.write_all(&frames).await.unwrap();
        tokio::time::sleep(Duration::from_secs(30)).await;

        let ack = reply(ACK);
        let mut acks = [0; 20];
        peer.read_exact(&mut acks).await.unwrap();
        assert_eq!(acks, [&ack[..], &ack[..]].concat()[..]);
        let retry = user_data(&read_frame(&mut peer).await).unwrap();
        assert_eq!(retry.1, unsolicited.1);
        let response = user_data(&read_frame(&mut peer).await).unwrap();
        assert_eq!(response.1[..2], [0xC1, 0x81]);
    })
    .await;
}

// catches a read arm that ignores the fault it reads under `LinkErrorMode::Close`, or a driver that
// ends the session with another reason
#[tokio::test(start_paused = true)]
async fn a_malformed_frame_ends_the_session_with_its_link_fault() {
    watchdog(async {
        let (mut task, _handle) = new_task(false, NullApplication);
        let (stream, mut peer) = tokio::io::duplex(64);
        let driver = tokio::spawn(async move {
            let mut phys = PhysLayer::duplex(stream);
            task.run(&mut phys, None).await
        });

        peer.write_all(&[0x05, 0x65]).await.unwrap();
        // the fault of a header with the same bad second start byte
        let fault = LinkIdentity::from_header(&[0x05, 0x65, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap_err();
        assert_eq!(driver.await.unwrap(), RunError::Link(fault));
    })
    .await;
}

/// Properties of a link-layer reply the read arm writes to a stream with little room, when the
/// driver drops the arm, or the token it lends, at arbitrary points:
///
/// - `a_reply_resumes_where_a_cancelled_arm_stopped`: the peer receives every byte of the reply
///   once and in order, and the arm yields the input the reply answers once, after it: once
///   during the steps or, if not then, once when run to completion, and never after.
/// - `a_transmission_follows_the_whole_reply`: a transmission staged while the reply waits goes
///   out after the rest of the reply, whose input, left ready by a dropped future that would have
///   handled it, is yielded once after that.
///
/// The oracle compares what the peer received with the reply, and the reply followed by the
/// transmission's frame, and counts the inputs the arm yields; it's independent of the write
/// progress the arm keeps. Each case draws a duplex of 1 to 12 bytes and up to 15 steps that each
/// either run the arm, polled up to 3 times and then dropped (0 drops the token without running
/// it), or let the peer read up to 12 bytes; so the reply is untouched, partly written or done when
/// the steps end. The transmission is a link status request that the keep-alive timer stages, and
/// the peer reads up to 16 bytes after each of its stalled polls. The reply answers a link status
/// request, which the core ignores, so only the arm's yields count it. A duplex isn't flushed:
/// `tls::read_arm_resumes_a_cancelled_flush_of_a_reply` pins a pending flush. Each case runs under
/// the watchdog, since a call that loops forever inside one poll would otherwise hang the test.
mod properties {
    use std::pin::Pin;
    use std::task::{Context, Waker};

    use proptest::prelude::*;
    use tokio::io::{AsyncRead, ReadBuf};

    use super::*;

    #[derive(Copy, Clone, Debug)]
    enum Step {
        /// poll the arm this many times, then drop it
        Attempt(usize),
        /// the peer reads up to this many bytes
        Drain(usize),
    }

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            (0usize..=3).prop_map(Step::Attempt),
            (1usize..=12).prop_map(Step::Drain),
        ]
    }

    /// read up to `max` bytes the peer has been sent, without waiting
    fn drain(peer: &mut DuplexStream, max: usize, received: &mut Vec<u8>) {
        let mut buffer = [0; 16];
        let mut buf = ReadBuf::new(&mut buffer[..max.min(16)]);
        let poll = Pin::new(peer).poll_read(&mut Context::from_waker(Waker::noop()), &mut buf);
        if let Poll::Ready(Ok(())) = poll {
            received.extend_from_slice(buf.filled());
        }
    }

    /// Run a case on its own runtime under the [`watchdog`], returning its result to proptest
    fn guarded<F: FnOnce() -> Result<(), TestCaseError>>(case: F) -> Result<(), TestCaseError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(|err| TestCaseError::fail(err.to_string()))?;
        runtime.block_on(async {
            let mut result = Ok(());
            watchdog(tokio::task::unconstrained(async { result = case() })).await;
            result
        })
    }

    /// A core whose keep-alive is due 10 s after it starts, holding a link status request from
    /// the master, and the stream its replies go to
    struct Case {
        core: Outstation<NullApplication, DatabaseOwner>,
        io: PhysLayer,
        peer: DuplexStream,
        progress: WriteProgress,
        received: Vec<u8>,
    }

    /// the core's time while the arm runs
    const START: Duration = Duration::ZERO;
    /// when the keep-alive is due
    const KEEP_ALIVE: Duration = Duration::from_secs(10);

    impl Case {
        fn new(capacity: usize) -> Self {
            let config = base_config().keep_alive(Some(Period::saturating(KEEP_ALIVE)));
            let mut core = new_core(&config, STREAM, PhysAddr::NONE);
            buffer(
                &mut core,
                at(START),
                &from_master(REQUEST_LINK_STATUS),
                PhysAddr::NONE,
            );
            // the reply is formatted, and its token dropped
            let Output::Wait { read, .. } = core.poll(at(START)) else {
                panic!("expected the read arm");
            };
            assert!(matches!(read.step(), ReadStep::Reply { .. }));
            let (io, peer) = tokio::io::duplex(capacity);
            Self {
                core,
                io: PhysLayer::duplex(io),
                peer,
                progress: WriteProgress::default(),
                received: Vec::new(),
            }
        }

        /// Run the read arm, polled up to `polls` times, handling the input it yields if `handle`
        /// and otherwise dropping the future that would handle it. Returns whether it yielded
        /// input
        fn attempt(&mut self, polls: usize, handle: bool) -> Result<bool, TestCaseError> {
            let Output::Wait { read, .. } = self.core.poll(at(START)) else {
                return Err(TestCaseError::fail("expected the read arm"));
            };
            let mut arm = pin!(read_arm(
                &mut self.io,
                &mut self.progress,
                PhysDecodeLevel::Nothing,
                read
            ));
            for _ in 0..polls {
                if let Poll::Ready(result) = poll_once(arm.as_mut()) {
                    let Ok(input) = result else {
                        return Err(TestCaseError::fail("the arm failed"));
                    };
                    let handling = input.handle(at(START));
                    if handle {
                        prop_assert!(poll_once(pin!(handling)).is_ready());
                    }
                    // otherwise the future is dropped before it's polled, which leaves the input
                    // ready
                    return Ok(true);
                }
            }
            Ok(false)
        }

        fn drain(&mut self, max: usize) {
            drain(&mut self.peer, max, &mut self.received);
        }

        /// Take `steps`, checking after each that the peer received a part of the reply, and
        /// return how many inputs the arm yielded
        fn steps(&mut self, steps: Vec<Step>, handle: bool) -> Result<usize, TestCaseError> {
            let expected = reply(LINK_STATUS);
            let mut yields: usize = 0;
            for step in steps {
                match step {
                    Step::Attempt(polls) => {
                        if self.attempt(polls, handle)? {
                            yields = yields.saturating_add(1);
                        }
                    }
                    Step::Drain(max) => self.drain(max),
                }
                prop_assert!(expected.starts_with(&self.received), "{:?}", self.received);
            }
            Ok(yields)
        }

        /// Run the arm, letting the peer read after each poll, until it yields input
        fn until_input(&mut self, handle: bool) -> Result<(), TestCaseError> {
            for _ in 0..64 {
                if self.attempt(1, handle)? {
                    return Ok(());
                }
                self.drain(16);
            }
            Err(TestCaseError::fail("the arm yielded no input"))
        }

        /// The arm waits for more bytes, and yields nothing
        fn no_more_input(&mut self) -> Result<(), TestCaseError> {
            for _ in 0..2 {
                prop_assert!(!self.attempt(2, true)?);
            }
            Ok(())
        }
    }

    fn resume_after_cancellations(capacity: usize, steps: Vec<Step>) -> Result<(), TestCaseError> {
        let mut case = Case::new(capacity);
        let mut yields = case.steps(steps, true)?;
        if yields == 0 {
            case.until_input(true)?;
            yields = 1;
        }
        prop_assert_eq!(yields, 1);
        case.no_more_input()?;
        for _ in 0..2 {
            case.drain(16);
        }
        prop_assert_eq!(case.received, reply(LINK_STATUS));
        Ok(())
    }

    fn transmit_after_cancellations(
        capacity: usize,
        steps: Vec<Step>,
    ) -> Result<(), TestCaseError> {
        let mut case = Case::new(capacity);
        // input the arm yields isn't handled, which leaves it ready
        case.steps(steps, false)?;

        let later = at(KEEP_ALIVE);
        let Case {
            core,
            io,
            peer,
            progress,
            received,
        } = &mut case;
        let Output::Transmit { tx, .. } = core.poll(later) else {
            return Err(TestCaseError::fail("expected a transmission"));
        };
        let mut next = Some(tx);
        while let Some(tx) = next {
            {
                let chunk = tx.bytes();
                let mut write = pin!(io.write_frame(
                    chunk.bytes(),
                    chunk.destination(),
                    progress,
                    PhysDecodeLevel::Nothing
                ));
                let mut finished = false;
                for _ in 0..64 {
                    if let Poll::Ready(result) = poll_once(write.as_mut()) {
                        prop_assert!(result.is_ok());
                        finished = true;
                        break;
                    }
                    drain(peer, 16, received);
                }
                prop_assert!(finished);
            }
            next = tx.next(later);
        }
        for _ in 0..2 {
            drain(peer, 16, received);
        }
        prop_assert_eq!(
            &*received,
            &[reply(LINK_STATUS), reply(REQUEST_LINK_STATUS)].concat()
        );

        case.until_input(true)?;
        case.no_more_input()
    }

    proptest! {
        #![proptest_config(crate::util::test_support::proptest_config(128))]

        /// However often the read arm is dropped while it writes a reply to a stream with little
        /// room, the peer receives the reply once and the arm yields its input once
        #[test]
        fn a_reply_resumes_where_a_cancelled_arm_stopped(
            capacity in 1usize..=12,
            steps in prop::collection::vec(step(), 0..16),
        ) {
            guarded(|| resume_after_cancellations(capacity, steps))?;
        }

        /// However often the read arm is dropped while it writes a reply, a transmission staged
        /// after it sends the rest of the reply before its own frame, and the input follows
        #[test]
        fn a_transmission_follows_the_whole_reply(
            capacity in 1usize..=12,
            steps in prop::collection::vec(step(), 0..16),
        ) {
            guarded(|| transmit_after_cancellations(capacity, steps))?;
        }
    }
}

#[cfg(feature = "enable-tls")]
mod tls {
    use super::*;
    use crate::phys::Socket;
    use crate::util::test_support::tls::bounded_duplex;

    // a frame whose ciphertext doesn't fit the duplex
    const FRAME: [u8; 292] = [0xAB; 292];

    // catches a read arm that, resumed after it was dropped while flushing a reply, writes the
    // reply again, or that hands over the input before the flush completes
    #[tokio::test]
    async fn read_arm_resumes_a_cancelled_flush_of_a_reply() {
        watchdog(async {
            let (mut client, mut server) = bounded_duplex().await;
            // ciphertext the server hasn't read fills the duplex
            assert!(matches!(
                poll_once(pin!(client.write_all(&FRAME))),
                Poll::Ready(Ok(()))
            ));
            let mut io = DuplexStream::into_tls_phys(tokio_rustls::TlsStream::from(client));
            let now = at(Duration::ZERO);
            let mut core = new_core(&base_config(), STREAM, PhysAddr::NONE);
            buffer(
                &mut core,
                now,
                &from_master(REQUEST_LINK_STATUS),
                PhysAddr::NONE,
            );
            let mut progress = WriteProgress::default();

            // rustls takes the reply, which can't be flushed until the server reads
            {
                let Output::Wait { read, .. } = core.poll(now) else {
                    panic!("expected the read arm");
                };
                let arm = read_arm(&mut io, &mut progress, PhysDecodeLevel::Nothing, read);
                assert!(poll_once(pin!(arm)).is_pending());
            }

            let mut received = [0; FRAME.len() + 10];
            let Output::Wait { read, .. } = core.poll(now) else {
                panic!("expected the read arm");
            };
            let (input, read) = tokio::join!(
                read_arm(&mut io, &mut progress, PhysDecodeLevel::Nothing, read),
                server.read_exact(&mut received)
            );
            drop(input.unwrap());
            read.unwrap();
            assert_eq!(
                received.as_slice(),
                [&FRAME[..], &reply(LINK_STATUS)].concat()
            );

            // the flush didn't send the reply a second time
            let mut more = [0; 1];
            assert!(poll_once(pin!(server.read(&mut more))).is_pending());
        })
        .await;
    }
}
