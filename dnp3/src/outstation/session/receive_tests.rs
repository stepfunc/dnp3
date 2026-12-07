// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Tests of the receive side over the outstation: the link-layer replies the driver writes and the
//! input the receive side yields after them, the races a stalled reply is and isn't part of, and
//! what the driver does with what the receive side yields.

use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dnp3_core::driver::{Input, LinkIdentity, MonotonicTime, Now, Output, ReceiveStep};
use dnp3_core::outstation::database::{Database, PreparedDatabase};
use dnp3_core::outstation::Outstation;
use dnp3_core::outstation::OutstationTransport;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use super::task::{OutstationSetup, OutstationTask};
use crate::app::control::{CommandStatus, Group12Var1};
use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::app::{BufferSize, Sequence, Timeout};
use crate::decode::{DecodeLevel, PhysDecodeLevel};
use crate::link::{EndpointAddress, LinkErrorMode, LinkReadMode};
use crate::outstation::database::{
    Add, BinaryInputConfig, DatabaseAccess, DatabaseConfig, EventBufferConfig, EventClass, Update,
    UpdateOptions,
};
use crate::outstation::{
    OperateType, OutstationApplication, OutstationConfig, OutstationHandle, RestartDelay,
};
use crate::phys::{PhysAddr, PhysLayer};
use crate::session::io::write_reply;
use crate::udp::OutstationUdpConfig;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::test_support::{
    link_frame, outstation_builder, outstation_config, poll_once, segment_frame,
    spawn_null_outstation, transport_header, user_data, watchdog, NullApplication,
    LINK_HEADER_LENGTH, MAX_APP_BYTES_PER_FRAME, MAX_LINK_FRAME_LENGTH,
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
const ACK: u8 = 0x00;
const FCB: u8 = 0x20;

/// an ACK from link address 1 to 1024, which the outstation ignores
const ACK_TO_ANOTHER: [u8; 10] = [0x05, 0x64, 0x05, 0x00, 0x00, 0x04, 0x01, 0x00, 0x19, 0xA6];

/// A frame from the master without user data
fn from_master(control: u8) -> Vec<u8> {
    link_frame(0x80 | control, OUTSTATION, MASTER, &[])
}

/// A frame from the master carrying one segment of a fragment
fn segment(control: u8, fir: bool, fin: bool, seq: u8, data: &[u8]) -> Vec<u8> {
    segment_frame(
        0x80 | control,
        OUTSTATION,
        MASTER,
        transport_header(fir, fin, seq),
        data,
    )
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

/// A stream that closes on a malformed frame
const STREAM: OutstationTransport = OutstationTransport::stream(LinkErrorMode::Close);

fn new_core(
    config: &OutstationConfig,
    transport: OutstationTransport,
) -> Outstation<NullApplication, Database> {
    let mut db = Database::new(DatabaseConfig::new(EventBufferConfig::all_types(10)));
    db.with_database(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    });
    let mut core = Outstation::new(
        config,
        transport,
        PreparedDatabase::new(db),
        NullApplication,
        MonotonicTime::from_elapsed(Duration::ZERO),
    );
    core.begin_session(None);
    core
}

/// The transport header and data of every frame of the transmission the core offers at `now`,
/// written at `now`, with the destination of each
fn transmission(
    core: &mut Outstation<NullApplication, Database>,
    now: Now,
) -> Vec<(Vec<u8>, PhysAddr)> {
    let mut frames = Vec::new();
    let Output::Transmit { tx, .. } = core.poll(now) else {
        panic!("expected a transmission");
    };
    let mut next = Some(tx);
    while let Some(tx) = next {
        let chunk = tx.chunk();
        frames.push((chunk.bytes().to_vec(), chunk.destination()));
        next = tx.written(now);
    }
    frames
}

/// The fragment the core transmits next at `now`, in a single frame
fn response(core: &mut Outstation<NullApplication, Database>, now: Now) -> Vec<u8> {
    let frames = transmission(core, now);
    assert_eq!(frames.len(), 1);
    let (header, data) = user_data(&frames[0].0).expect("a response");
    // FIR and FIN
    assert_eq!(header & 0xC0, 0xC0);
    data
}

/// Feed `bytes` from `source` to the core's receive side while it holds nothing, without stepping
/// past the read
fn buffer(
    core: &mut Outstation<NullApplication, Database>,
    now: Now,
    bytes: &[u8],
    source: PhysAddr,
) {
    let Output::Wait { receive, .. } = core.poll(now) else {
        panic!("expected the receive side");
    };
    let ReceiveStep::Read { mut read, .. } = receive.step() else {
        panic!("expected a read");
    };
    let count = read
        .space()
        .iter_mut()
        .zip(bytes)
        .map(|(dest, src)| *dest = *src)
        .count();
    assert_eq!(count, bytes.len());
    drop(read.received(count, source));
}

/// Feed `request` from the master at `source` to the core's receive side at `now`, and handle it
fn run_request(
    core: &mut Outstation<NullApplication, Database>,
    now: Now,
    source: PhysAddr,
    request: &[u8],
) {
    let frame = segment(UNCONFIRMED_USER_DATA, true, true, 0, request);
    let input = read_input(core, now, &frame, source).expect("the request");
    assert!(poll_once(pin!(input.handle(now))).is_ready());
}

/// Poll `core` at `now`, which must have nothing to send, and feed its receive side `bytes` read
/// from `source`, until it yields input or has read them all without any
fn read_input<'a>(
    core: &'a mut Outstation<NullApplication, Database>,
    now: Now,
    mut bytes: &[u8],
    source: PhysAddr,
) -> Option<Input<'a, Outstation<NullApplication, Database>>> {
    let Output::Wait { mut receive, .. } = core.poll(now) else {
        panic!("the outstation had something to send before the bytes arrived");
    };
    loop {
        receive = match receive.step() {
            ReceiveStep::Read { mut read, .. } => {
                if bytes.is_empty() {
                    return None;
                }
                let count = read
                    .space()
                    .iter_mut()
                    .zip(bytes)
                    .map(|(dest, src)| *dest = *src)
                    .count();
                bytes = bytes.get(count..).unwrap_or_default();
                read.received(count, source)
            }
            ReceiveStep::Input { input, .. } => return Some(input),
            step => panic!("unexpected {step:?}"),
        };
    }
}

/// A core configured for unsolicited responses, receiving as `receive` says, whose remote is
/// `remote`, which had its null unsolicited response confirmed and unsolicited responses enabled by
/// the master at `remote`, and then sent binary input 0's event in an unsolicited response at
/// `now`, whose transport header and data it returns, and which waits for its confirm
fn awaiting_unsolicited_confirm(
    transport: OutstationTransport,
    remote: PhysAddr,
    now: Now,
) -> (Outstation<NullApplication, Database>, (u8, Vec<u8>)) {
    let config = base_config().unsolicited(true);
    let mut core = new_core(&config, transport);
    let master = remote;
    assert_eq!(response(&mut core, now), [0xF0, 0x82, 0x80, 0x00]);
    run_request(&mut core, now, master, &[0xD0, 0x00]);
    // ENABLE_UNSOLICITED for class 1
    run_request(&mut core, now, master, &[0xC0, 0x14, 60, 2, 0x06]);
    assert_eq!(response(&mut core, now), [0xC0, 0x81, 0x80, 0x00]);
    core.with_database(|db| {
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

// catches a receive side that hands over the input before the replies it held up, or loses it; a
// reply that takes a transport sequence number, or a retry that doesn't take the next one; and a
// retry staged before the confirm times out, ahead of the response to a request already received
#[tokio::test(start_paused = true)]
async fn a_reply_is_followed_by_its_input_and_the_retry_comes_at_the_next_poll() {
    watchdog(async {
        let start = at(Duration::ZERO);
        let (mut core, unsolicited) = awaiting_unsolicited_confirm(STREAM, PhysAddr::NONE, start);
        let (io, mut peer) = tokio::io::duplex(64);
        let mut io = PhysLayer::duplex(io);
        let level = PhysDecodeLevel::Nothing;

        // DELAY_MEASURE in confirmed user data, which the core ACKs, then hands over
        let frames = [
            from_master(RESET_LINK_STATES),
            confirmed(true, &DELAY_MEASURE),
        ]
        .concat();
        buffer(&mut core, start, &frames, PhysAddr::NONE);
        let now = at(Duration::from_secs(1));
        {
            let Output::Wait { mut receive, .. } = core.poll(now) else {
                panic!("expected the receive side");
            };
            let input = loop {
                receive = match receive.step() {
                    ReceiveStep::Reply { reply, .. } => {
                        write_reply(&mut io, level, reply).await.unwrap()
                    }
                    ReceiveStep::Input { input, .. } => break input,
                    step => panic!("unexpected {step:?}"),
                };
            };
            input.handle(now).await;
        }
        let ack = reply(ACK);
        let mut acks = [0; 20];
        peer.read_exact(&mut acks).await.unwrap();
        assert_eq!(acks, [&ack[..], &ack[..]].concat()[..]);

        // the response, before the confirm times out
        let frames = transmission(&mut core, now);
        assert_eq!(frames.len(), 1);
        let (response_header, response) = user_data(&frames[0].0).expect("a response");
        assert_eq!(response[..2], [0xC1, 0x81]);
        assert_eq!(
            response_header,
            transport_header(true, true, unsolicited.0.wrapping_add(1) & 0x3F)
        );
        let Output::Wait { deadline, .. } = core.poll(now) else {
            panic!("expected the confirm wait");
        };
        assert_eq!(
            deadline,
            Some(MonotonicTime::from_elapsed(Duration::from_secs(5)))
        );

        // then the retry, at the poll after the confirm times out, with the next sequence number
        let frames = transmission(&mut core, at(Duration::from_secs(5)));
        assert_eq!(frames.len(), 1);
        let (header, data) = user_data(&frames[0].0).expect("a response");
        assert_eq!(data, unsolicited.1);
        assert_eq!(
            header,
            transport_header(true, true, unsolicited.0.wrapping_add(2) & 0x3F)
        );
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
    let database = Database::new(DatabaseConfig::new(EventBufferConfig::all_types(5)));
    let (setup, handle) = OutstationSetup::new(config, database, DecodeLevel::nothing());
    let task = OutstationTask::with_transport(
        Enabled::Yes,
        OutstationTransport::stream(LinkErrorMode::Close),
        setup,
        application,
    );
    (task, handle)
}

// catches a reset on replacement that keeps the core's reply, which the new connection would get
// before its own first frame, or that keeps the input the reply held up, which the new connection
// would deliver: here a cold restart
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

/// A task with unsolicited responses enabled for class 1, whose binary input 0 reports class 1
/// events, idle over a duplex that holds 15 unread bytes, with its handle, the peer and the run,
/// which ends the session
async fn unsolicited_over_a_small_duplex() -> (
    OutstationHandle,
    DuplexStream,
    tokio::task::JoinHandle<RunError>,
) {
    let (mut task, handle) = new_task(true, NullApplication);
    handle.transaction(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    });
    let (stream, mut peer) = tokio::io::duplex(15);
    let driver = tokio::spawn(async move {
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
    (handle, peer, driver)
}

/// A change of binary input 0, which reports an event
fn change_binary_input(handle: &OutstationHandle) {
    handle.transaction(|db| {
        db.update(
            0,
            &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
    });
}

/// A task whose unsolicited response carrying binary input 0's event waits for its confirm, which
/// times out 5 s after the start, over a duplex that holds 15 unread bytes, with its handle, the
/// peer, the data of the unsolicited response and the run, which ends the session
async fn awaiting_confirm_over_a_small_duplex() -> (
    OutstationHandle,
    DuplexStream,
    Vec<u8>,
    tokio::task::JoinHandle<RunError>,
) {
    let (handle, mut peer, driver) = unsolicited_over_a_small_duplex().await;
    // binary input 0's event in an unsolicited response, which the peer doesn't confirm
    change_binary_input(&handle);
    let unsolicited = user_data(&read_frame(&mut peer).await).unwrap();
    assert_eq!(unsolicited.1[..2], [0xF1, 0x82]);
    (handle, peer, unsolicited.1, driver)
}

/// Send DELAY_MEASURE in confirmed user data after a link reset, and give the task time to write
/// what fits of the two ACKs: all of the first and half of the second
async fn stall_an_ack(peer: &mut DuplexStream) {
    let frames = [
        from_master(RESET_LINK_STATES),
        confirmed(true, &DELAY_MEASURE),
    ]
    .concat();
    peer.write_all(&frames).await.unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
}

// catches a driver that cancels a stalled reply for a handle message and writes it again from its
// start, so the peer gets its first bytes twice; and one that loses the input the reply held up,
// or handles it after the confirm timeout's retry
#[tokio::test(start_paused = true)]
async fn a_stalled_ack_outlasts_a_handle_message_and_its_input_goes_before_the_retry() {
    watchdog(async {
        let (handle, mut peer, unsolicited, driver) = awaiting_confirm_over_a_small_duplex().await;
        stall_an_ack(&mut peer).await;
        handle
            .set_decode_level(DecodeLevel::nothing())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!driver.is_finished());

        let ack = reply(ACK);
        let mut acks = [0; 20];
        peer.read_exact(&mut acks).await.unwrap();
        assert_eq!(acks, [&ack[..], &ack[..]].concat()[..]);
        let response = user_data(&read_frame(&mut peer).await).unwrap();
        assert_eq!(response.1[..2], [0xC1, 0x81]);
        // then the retry, once the confirm times out
        let retry = user_data(&read_frame(&mut peer).await).unwrap();
        assert_eq!(retry.1, unsolicited);
        assert!(!driver.is_finished());
    })
    .await;
}

// catches a driver that polls the core again after a reply, before it takes the input the reply
// held up: an event that arrived while the reply stalled would go out in an unsolicited response
// ahead of the response to the request the reply acknowledged
#[tokio::test(start_paused = true)]
async fn a_request_acknowledged_by_a_stalled_reply_is_answered_before_an_event_that_arrived_meanwhile(
) {
    watchdog(async {
        let (handle, mut peer, driver) = unsolicited_over_a_small_duplex().await;
        stall_an_ack(&mut peer).await;
        change_binary_input(&handle);
        tokio::time::sleep(Duration::from_millis(10)).await;

        let ack = reply(ACK);
        let mut acks = [0; 20];
        peer.read_exact(&mut acks).await.unwrap();
        assert_eq!(acks, [&ack[..], &ack[..]].concat()[..]);
        let response = user_data(&read_frame(&mut peer).await).unwrap();
        assert_eq!(response.1[..2], [0xC1, 0x81]);
        let unsolicited = user_data(&read_frame(&mut peer).await).unwrap();
        assert_eq!(unsolicited.1[1], 0x82);
        assert!(!driver.is_finished());
    })
    .await;
}

// catches a driver that doesn't race a stalled reply against the wait's deadline, so a peer that
// stops reading holds up the confirm timeout forever, or that goes on with the connection once
// the deadline cut the reply short, which would write the next frame after half a reply
#[tokio::test(start_paused = true)]
async fn a_reply_still_stalled_at_the_deadline_ends_the_connection() {
    watchdog(async {
        let (_handle, mut peer, _, driver) = awaiting_confirm_over_a_small_duplex().await;
        stall_an_ack(&mut peer).await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        let timed_out = RunError::Io(std::io::ErrorKind::TimedOut.into());
        assert_eq!(driver.await.unwrap(), timed_out);
    })
    .await;
}

// catches a driver that checks the wait's deadline before the reply it races: a peer that reads
// the stalled reply just as the deadline passes would lose a connection whose reply completes at
// once
#[tokio::test(start_paused = true)]
async fn a_reply_that_can_complete_when_the_deadline_passes_keeps_the_connection() {
    watchdog(async {
        let (_handle, mut peer, unsolicited, driver) = awaiting_confirm_over_a_small_duplex().await;
        // the confirm times out 5 s after the unsolicited response was sent, which was now. This
        // timer, set before the task's, wakes this task first when the deadline passes
        let mut deadline = pin!(tokio::time::sleep(Duration::from_secs(5)));
        assert!(poll_once(deadline.as_mut()).is_pending());
        stall_an_ack(&mut peer).await;
        // the peer reads what the stalled ACKs left in the duplex as the deadline passes, before
        // the task runs again, so it sees both at once
        deadline.await;
        let mut written = [0; 15];
        peer.read_exact(&mut written).await.unwrap();

        let mut rest = [0; 5];
        peer.read_exact(&mut rest).await.unwrap();
        let ack = reply(ACK);
        assert_eq!(
            [&written[..], &rest[..]].concat(),
            [&ack[..], &ack[..]].concat()
        );
        let response = user_data(&read_frame(&mut peer).await).unwrap();
        assert_eq!(response.1[..2], [0xC1, 0x81]);
        let retry = user_data(&read_frame(&mut peer).await).unwrap();
        assert_eq!(retry.1, unsolicited);
        assert!(!driver.is_finished());
    })
    .await;
}

// catches a driver that writes a stalled reply under no race at all, so a shutdown or a disable
// waits for a peer that may never read
#[tokio::test(start_paused = true)]
async fn a_stalled_reply_is_cancelled_by_a_shutdown_and_a_disable() {
    for expected in [StopReason::Shutdown, StopReason::Disable] {
        watchdog(async move {
            let (handle, mut peer, _, driver) = awaiting_confirm_over_a_small_duplex().await;
            stall_an_ack(&mut peer).await;
            assert!(!driver.is_finished());
            match expected {
                StopReason::Shutdown => handle.shutdown(),
                StopReason::Disable => handle.disable().await.unwrap(),
            }
            // at once, not at the deadline, which would end the run too
            let stopped = tokio::time::timeout(Duration::from_millis(100), driver).await;
            assert_eq!(stopped.unwrap().unwrap(), RunError::Stop(expected));
        })
        .await;
    }
}

/// Counts the CROBs it operates, and stops its outstation as `stop` says once the first request's
/// controls end
#[derive(Clone)]
struct StopsAfterControls {
    operated: Arc<AtomicUsize>,
    handle: Arc<std::sync::Mutex<Option<OutstationHandle>>>,
    stop: StopReason,
}

impl OutstationApplication for StopsAfterControls {
    async fn operate_crob(
        &mut self,
        _control: Group12Var1,
        _index: u16,
        _op_type: OperateType,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.operated.fetch_add(1, Ordering::Relaxed);
        CommandStatus::Success
    }

    async fn end_controls(&mut self, _database: &mut impl DatabaseAccess) {
        let handle = self.handle.lock().unwrap().take();
        if let Some(handle) = handle {
            match self.stop {
                StopReason::Shutdown => handle.shutdown(),
                StopReason::Disable => handle.disable().await.unwrap(),
            }
        }
    }
}

/// DIRECT_OPERATE_NO_ACK of a CROB that latches point 0 on, with application and transport
/// sequence `seq`, in unconfirmed user data
fn operate_no_ack(seq: u8) -> Vec<u8> {
    let request = [
        0xC0 | seq,
        0x06,
        12,
        1,
        0x17,
        0x01,
        0x00,
        0x03,
        0x01,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0x00,
    ];
    segment(UNCONFIRMED_USER_DATA, true, true, seq, &request)
}

// catches a wait that hands over input its receive side already holds after a stop was requested:
// of two requests read together, the second would run its controls after the application stopped
// the outstation while handling the first
#[tokio::test(start_paused = true)]
async fn a_stop_requested_while_handling_input_goes_before_the_input_read_with_it() {
    for stop in [StopReason::Shutdown, StopReason::Disable] {
        watchdog(async move {
            let operated = Arc::new(AtomicUsize::new(0));
            let slot = Arc::new(std::sync::Mutex::new(None));
            let application = StopsAfterControls {
                operated: operated.clone(),
                handle: slot.clone(),
                stop,
            };
            let (mut task, handle) = new_task(false, application);
            *slot.lock().unwrap() = Some(handle.clone());
            let (stream, mut peer) = tokio::io::duplex(1024);
            let driver = tokio::spawn(async move {
                let mut phys = PhysLayer::duplex(stream);
                task.run(&mut phys, None).await
            });

            peer.write_all(&[operate_no_ack(0), operate_no_ack(1)].concat())
                .await
                .unwrap();
            let stopped = tokio::time::timeout(Duration::from_secs(1), driver).await;
            assert_eq!(stopped.unwrap().unwrap(), RunError::Stop(stop));
            assert_eq!(operated.load(Ordering::Relaxed), 1, "{stop:?}");
        })
        .await;
    }
}

/// Counts its unsolicited confirm timeouts, and takes 6 s over the controls of a request before it
/// shuts its outstation down
#[derive(Clone)]
struct SlowShutdown {
    timeouts: Arc<AtomicUsize>,
    handle: Arc<std::sync::Mutex<Option<OutstationHandle>>>,
}

impl OutstationApplication for SlowShutdown {
    async fn end_controls(&mut self, _database: &mut impl DatabaseAccess) {
        tokio::time::sleep(Duration::from_secs(6)).await;
        let handle = self.handle.lock().unwrap().take();
        if let Some(handle) = handle {
            handle.shutdown();
        }
    }

    fn on_unsolicited_confirm_timeout(&mut self, _ecsn: Sequence, _retry: bool) {
        self.timeouts.fetch_add(1, Ordering::Relaxed);
    }
}

// catches a step that polls the core before it checks for a shutdown: a confirm timeout that
// passed while the application handled a request would be reported to it after it shut the
// outstation down
#[tokio::test(start_paused = true)]
async fn no_confirm_timeout_is_reported_after_a_shutdown_requested_while_handling_input() {
    watchdog(async {
        let timeouts = Arc::new(AtomicUsize::new(0));
        let slot = Arc::new(std::sync::Mutex::new(None));
        let application = SlowShutdown {
            timeouts: timeouts.clone(),
            handle: slot.clone(),
        };
        let (mut task, handle) = new_task(true, application);
        *slot.lock().unwrap() = Some(handle.clone());
        handle.transaction(|db| {
            db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        });
        let (stream, mut peer) = tokio::io::duplex(1024);
        let run = async {
            let mut phys = PhysLayer::duplex(stream);
            task.run(&mut phys, None).await
        };
        let peer_side = async {
            // the null unsolicited response, confirmed, then unsolicited responses enabled
            read_frame(&mut peer).await;
            let confirm = segment(UNCONFIRMED_USER_DATA, true, true, 0, &[0xD0, 0x00]);
            peer.write_all(&confirm).await.unwrap();
            let enable = [0xC0, 0x14, 60, 2, 0x06];
            peer.write_all(&segment(UNCONFIRMED_USER_DATA, true, true, 1, &enable))
                .await
                .unwrap();
            read_frame(&mut peer).await;
            // an unsolicited response, whose confirm times out in 5 s, then a request whose
            // controls take 6 s
            change_binary_input(&handle);
            read_frame(&mut peer).await;
            peer.write_all(&operate_no_ack(2)).await.unwrap();
            std::future::pending::<()>().await;
        };
        let stopped = tokio::select! {
            stopped = run => stopped,
            _ = peer_side => panic!("the peer side ended"),
        };
        assert_eq!(stopped, RunError::Stop(StopReason::Shutdown));
        assert_eq!(timeouts.load(Ordering::Relaxed), 0);
    })
    .await;
}

// catches a receive side that ignores the fault it reads under `LinkErrorMode::Close`, or a driver
// that ends the session with another reason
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
