// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Tests of the outstation's Tokio driver over the database its handles share: callbacks that lock
//! it from inside a session, and the session's races (stalled writes and replies, a disable or a
//! shutdown, decode levels, deadlines, connection replacement), on duplex streams and UDP sockets

use std::assert_matches;
use std::cell::Cell;
use std::collections::BTreeSet;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dnp3_core::driver::{Action, LinkIdentity, MonotonicTime, Now};
use dnp3_core::outstation::database::Database;
use dnp3_core::outstation::{
    ChannelConfig, Outstation, OutstationSetup as CoreSetup, OutstationTransport, Session,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use super::task::{ChannelSetup, OutstationRunner};
use crate::app::attr::{AttrProp, AttrSet, Attribute, OwnedAttrValue, OwnedAttribute, StringAttr};
use crate::app::control::{CommandStatus, Group12Var1};
use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::app::{BufferSize, FunctionCode, Period, RequestHeader, Sequence, Timestamp};
use crate::decode::{AppDecodeLevel, DecodeLevel, PhysDecodeLevel};
use crate::link::{EndpointAddress, LinkErrorMode, LinkReadMode};
use crate::outstation::database::{
    Add, AnalogInputConfig, BinaryInputConfig, CounterConfig, DatabaseAccess, DatabaseConfig,
    EventBufferConfig, EventClass, SharedDatabase, Update, UpdateOptions,
};
use crate::outstation::{
    ApplicationIin, BroadcastAction, BufferState, FreezeType, OperateType, OutstationApplication,
    OutstationBuilder, OutstationChannel, OutstationChannelConfig, OutstationConfig,
    OutstationHandle, PointIndices, PointType, RequestError, RestartDelay,
};
use crate::phys::{PhysAddr, PhysLayer};
use crate::udp::OutstationUdpConfig;
use crate::util::lifecycle::{RunError, StopReason};
use crate::util::test_support::{
    link_frame, outstation_config, poll_once, segment_frame, spawn_null_outstation,
    transport_header, user_data, watchdog, NullApplication, LINK_HEADER_LENGTH, MASTER_USER_DATA,
    MAX_APP_BYTES_PER_FRAME, MAX_LINK_FRAME_LENGTH,
};

const OUTSTATION: u16 = 10;
const MASTER: u16 = 1;

/// The link address `value`, which isn't a special one
fn address(value: u16) -> EndpointAddress {
    EndpointAddress::try_new(value).unwrap()
}
/// the address of a broadcast that doesn't ask for a confirm
const BROADCAST: u16 = 0xFFFF;

/// The time the tests give the core, which moves only when a test advances it
struct TestClock(Cell<Duration>);

impl TestClock {
    fn new() -> Self {
        Self(Cell::new(Duration::ZERO))
    }

    fn advance(&self, delta: Duration) {
        self.0.set(self.0.get().saturating_add(delta));
    }

    fn monotonic(&self) -> MonotonicTime {
        MonotonicTime::from_elapsed(self.0.get())
    }

    // the outstation never reads the wall time
    fn now(&self) -> Now {
        Now::new(self.monotonic(), None)
    }
}

/// Give the session's reads `data` from the master to `destination` in a single frame, which the
/// session must hand over as input, and handle it in a single poll
fn run_sync_input<A: OutstationApplication, D: DatabaseAccess>(
    session: &mut Session<'_, A, D>,
    clock: &TestClock,
    destination: u16,
    data: &[u8],
) {
    let frame = segment_frame(
        MASTER_USER_DATA,
        destination,
        MASTER,
        transport_header(true, true, 0),
        data,
    );
    let mut bytes = &frame[..];
    // each read takes as many bytes as the session lends space for, until it has the request
    while let Action::Wait { mut read, .. } = session.poll(clock.now()) {
        assert!(!bytes.is_empty(), "the frame carried no request");
        let count = read
            .space()
            .iter_mut()
            .zip(bytes)
            .map(|(dest, src)| *dest = *src)
            .count();
        bytes = bytes.get(count..).unwrap_or_default();
        read.received(count, PhysAddr::NONE);
    }
    let Action::Input { input, .. } = session.poll(clock.now()) else {
        panic!("expected the request");
    };
    assert!(poll_once(pin!(input.handle(clock.now()))).is_ready());
}

/// Feed `data` from the master to the outstation
fn input_fragment<A: OutstationApplication, D: DatabaseAccess>(
    session: &mut Session<'_, A, D>,
    clock: &TestClock,
    data: &[u8],
) {
    run_sync_input(session, clock, OUTSTATION, data);
}

/// Write every frame of the fragment the session sends next, which must go to the master,
/// returning the fragment
fn send_expect_fragment<A: OutstationApplication, D: DatabaseAccess>(
    session: &mut Session<'_, A, D>,
    clock: &TestClock,
) -> Vec<u8> {
    let mut fragment = Vec::new();
    loop {
        let Action::Transmit { tx, .. } = session.poll(clock.now()) else {
            panic!("expected staged fragment");
        };
        let frame = tx.chunk().bytes();
        assert_eq!(frame[4..6], MASTER.to_le_bytes());
        let (header, data) = user_data(frame).expect("unexpected link status");
        tx.written(clock.now());
        fragment.extend(data);
        // FIN
        if header & 0x80 != 0 {
            return fragment;
        }
    }
}

/// Every outside-the-lock callback calls `transaction` on a cloned `OutstationHandle` and records
/// its name in `called`, proving none of them hold the DB mutex.
#[derive(Clone)]
struct ReentrantCallbacks {
    db: OutstationHandle,
    called: Arc<Mutex<BTreeSet<&'static str>>>,
}

impl ReentrantCallbacks {
    fn new(db: OutstationHandle, called: Arc<Mutex<BTreeSet<&'static str>>>) -> Self {
        Self { db, called }
    }

    fn touch_db(&self, name: &'static str) {
        // Acquiring the DB mutex here deadlocks if the outstation called this callback while
        // holding the database lock.
        self.db.transaction(|_| {});
        self.called.lock().unwrap().insert(name);
    }
}

impl OutstationApplication for ReentrantCallbacks {
    fn processing_delay_ms(&self) -> u16 {
        self.touch_db("processing_delay_ms");
        0
    }

    async fn write_absolute_time(&mut self, _time: Timestamp) -> Result<(), RequestError> {
        self.touch_db("write_absolute_time");
        Ok(())
    }

    fn application_iin(&self) -> ApplicationIin {
        self.touch_db("application_iin");
        ApplicationIin::default()
    }

    fn current_time(&self) -> Option<Timestamp> {
        self.touch_db("current_time");
        Some(Timestamp::new(0))
    }

    async fn cold_restart(&mut self) -> Option<RestartDelay> {
        self.touch_db("cold_restart");
        Some(RestartDelay::Milliseconds(10))
    }

    async fn warm_restart(&mut self) -> Option<RestartDelay> {
        self.touch_db("warm_restart");
        Some(RestartDelay::Milliseconds(10))
    }

    async fn freeze_counter(
        &mut self,
        _indices: PointIndices,
        _freeze_type: FreezeType,
        _database: &mut impl DatabaseAccess,
    ) -> Result<(), RequestError> {
        self.touch_db("freeze_counter");
        Ok(())
    }

    fn support_write_analog_dead_bands(&mut self) -> bool {
        self.touch_db("support_write_analog_dead_bands");
        true
    }

    fn begin_write_analog_dead_bands(&mut self) {
        self.touch_db("begin_write_analog_dead_bands");
    }

    fn write_analog_dead_band(&mut self, _index: u16, _dead_band: f64) {
        // Explicitly inside the DB lock; do not re-lock here.
        self.called.lock().unwrap().insert("write_analog_dead_band");
    }

    async fn end_write_analog_dead_bands(&mut self) {
        self.touch_db("end_write_analog_dead_bands");
    }

    fn support_assign_class(&mut self) -> bool {
        self.touch_db("support_assign_class");
        true
    }

    fn begin_assign_class(&mut self) {
        self.touch_db("begin_assign_class");
    }

    fn assign_class(
        &mut self,
        _point_type: PointType,
        _indices: PointIndices,
        _class: Option<EventClass>,
    ) {
        self.touch_db("assign_class");
    }

    async fn end_assign_class(&mut self) {
        self.touch_db("end_assign_class");
    }

    async fn write_device_attr(&mut self, _attr: Attribute<'_>) -> bool {
        self.touch_db("write_device_attr");
        true
    }

    fn begin_confirm(&mut self) {
        self.touch_db("begin_confirm");
    }

    fn event_cleared(&mut self, _id: u64) {
        // Explicitly inside the DB lock; do not re-lock here.
        self.called.lock().unwrap().insert("event_cleared");
    }

    async fn end_confirm(&mut self, _state: BufferState) {
        self.touch_db("end_confirm");
    }

    fn on_request_from_idle(&mut self, _header: RequestHeader) {
        self.touch_db("on_request_from_idle");
    }

    fn on_broadcast(&mut self, _function: FunctionCode, _action: BroadcastAction) {
        self.touch_db("on_broadcast");
    }

    fn on_solicited_confirm_wait(&mut self, _ecsn: Sequence) {
        self.touch_db("on_solicited_confirm_wait");
    }

    fn on_solicited_confirm_timeout(&mut self, _ecsn: Sequence) {
        self.touch_db("on_solicited_confirm_timeout");
    }

    fn on_solicited_confirmed(&mut self, _ecsn: Sequence) {
        self.touch_db("on_solicited_confirmed");
    }

    fn on_solicited_confirm_wait_new_request(&mut self) {
        self.touch_db("on_solicited_confirm_wait_new_request");
    }

    fn on_wrong_solicited_confirm_seq(&mut self, _ecsn: Sequence, _seq: Sequence) {
        self.touch_db("on_wrong_solicited_confirm_seq");
    }

    fn on_unexpected_confirm(&mut self, _unsolicited: bool, _seq: Sequence) {
        self.touch_db("on_unexpected_confirm");
    }

    fn on_unsolicited_confirm_wait(&mut self, _ecsn: Sequence) {
        self.touch_db("on_unsolicited_confirm_wait");
    }

    fn on_unsolicited_confirm_timeout(&mut self, _ecsn: Sequence, _retry: bool) {
        self.touch_db("on_unsolicited_confirm_timeout");
    }

    fn on_unsolicited_confirmed(&mut self, _ecsn: Sequence) {
        self.touch_db("on_unsolicited_confirmed");
    }

    fn on_restart_iin_cleared(&mut self) {
        self.touch_db("on_restart_iin_cleared");
    }

    fn begin_controls(&mut self) {
        self.touch_db("begin_controls");
    }

    async fn select_crob(
        &mut self,
        _control: Group12Var1,
        _index: u16,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.touch_db("select_crob");
        CommandStatus::Success
    }

    async fn operate_crob(
        &mut self,
        _control: Group12Var1,
        _index: u16,
        _op_type: OperateType,
        _database: &mut impl DatabaseAccess,
    ) -> CommandStatus {
        self.touch_db("operate_crob");
        CommandStatus::Success
    }

    async fn end_controls(&mut self, _database: &mut impl DatabaseAccess) {
        self.touch_db("end_controls");
    }
}

fn exchange_ok<A: OutstationApplication, D: DatabaseAccess>(
    session: &mut Session<'_, A, D>,
    clock: &TestClock,
    req: &[u8],
) {
    input_fragment(session, clock, req);
    let resp = send_expect_fragment(session, clock);
    assert!(
        resp.len() >= 4 && resp[3] == 0x00,
        "unexpected response or non-zero IIN2: {resp:02X?}"
    );
}

#[test]
fn outside_the_lock_callbacks_can_transact_on_database_handle_without_deadlock() {
    let clock = TestClock::new();
    let config = OutstationConfig::new(address(OUTSTATION))
        .master_address(address(MASTER))
        .support_unsolicited(true)
        .process_broadcast(true)
        .confirm_timeout(Period::from_secs(2));

    let mut owner = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(10)));
    owner.with_database(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        db.add(0, Some(EventClass::Class1), CounterConfig::default());
        db.add(0, Some(EventClass::Class1), AnalogInputConfig::default());
        db.define_attr(
            AttrProp::writable(),
            OwnedAttribute::new(
                AttrSet::Default,
                StringAttr::UserAssignedLocation.variation(),
                OwnedAttrValue::VisibleString("lab".to_string()),
            ),
        )
        .unwrap();
    });

    // the session's access and the callbacks' share the handle's lock
    let (channel, _messages) = OutstationChannel::create();
    let db = OutstationHandle::new(SharedDatabase::new(owner), channel);
    let database = db.clone();
    let called = Arc::new(Mutex::new(BTreeSet::new()));
    let callbacks = ReentrantCallbacks::new(db.clone(), called.clone());
    let mut core = Outstation::new(
        &ChannelConfig::default().keep_alive(None),
        CoreSetup::single(config, database, callbacks),
        OutstationTransport::stream(LinkErrorMode::Close),
        clock.monotonic(),
    );
    let mut session = core.begin_session(None);

    // 1. NULL unsolicited -> timeout -> second NULL -> confirm.
    assert_eq!(send_expect_fragment(&mut session, &clock)[1], 0x82);
    clock.advance(Duration::from_secs(2));
    assert_eq!(send_expect_fragment(&mut session, &clock)[1], 0x82);
    input_fragment(&mut session, &clock, &[0xD1, 0x00]);

    // 2. DELAY_MEASURE, WRITE g50v1, COLD_RESTART, WARM_RESTART, IMMEDIATE_FREEZE.
    exchange_ok(&mut session, &clock, &[0xC0, 0x17]);
    exchange_ok(
        &mut session,
        &clock,
        &[0xC1, 0x02, 50, 1, 0x07, 0x01, 0, 0, 0, 0, 0, 0],
    );
    exchange_ok(&mut session, &clock, &[0xC2, 0x0D]);
    exchange_ok(&mut session, &clock, &[0xC3, 0x0E]);
    exchange_ok(&mut session, &clock, &[0xC4, 0x07, 20, 0, 0x06]);

    // 3. WRITE analog deadband g34v1, ASSIGN_CLASS, WRITE device attr, WRITE IIN1.7=0.
    exchange_ok(
        &mut session,
        &clock,
        &[0xC5, 0x02, 34, 1, 0x00, 0x00, 0x00, 5, 0],
    );
    exchange_ok(&mut session, &clock, &[0xC6, 0x16, 60, 2, 0x06, 1, 0, 0x06]);
    exchange_ok(
        &mut session,
        &clock,
        &[
            0xC7,
            0x02,
            0,
            StringAttr::UserAssignedLocation.variation(),
            0x00,
            0x00,
            0x00,
            0x01,
            2,
            b'o',
            b'k',
        ],
    );
    exchange_ok(&mut session, &clock, &[0xC8, 0x02, 80, 1, 0x00, 7, 7, 0]);

    // 4. SELECT + OPERATE g12v1.
    let crob = [12, 1, 0x17, 1, 0, 0x03, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut select_req = vec![0xC9, 0x03];
    select_req.extend_from_slice(&crob);
    exchange_ok(&mut session, &clock, &select_req);

    let mut operate_req = vec![0xCA, 0x04];
    operate_req.extend_from_slice(&crob);
    exchange_ok(&mut session, &clock, &operate_req);

    // 5. Broadcast RECORD_CURRENT_TIME.
    run_sync_input(&mut session, &clock, BROADCAST, &[0xCB, 0x18]);

    // 6. Class 1 event -> READ -> wrong seq, unexpected unsol confirm, expected confirm.
    db.transaction(|db| {
        db.update(
            0,
            &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
    });
    exchange_ok(&mut session, &clock, &[0xCC, 0x01, 60, 2, 0x06]);
    input_fragment(&mut session, &clock, &[0xCD, 0x00]);
    input_fragment(&mut session, &clock, &[0xDC, 0x00]);
    input_fragment(&mut session, &clock, &[0xCC, 0x00]);

    // 7. Second event -> READ -> interrupt with new request -> READ -> confirm timeout.
    db.transaction(|db| {
        db.update(
            0,
            &BinaryInput::new(false, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
    });
    exchange_ok(&mut session, &clock, &[0xCD, 0x01, 60, 2, 0x06]);
    exchange_ok(&mut session, &clock, &[0xCE, 0x18]);
    exchange_ok(&mut session, &clock, &[0xCF, 0x01, 60, 2, 0x06]);
    clock.advance(Duration::from_secs(2));
    assert_matches!(session.poll(clock.now()), Action::Wait { .. });

    // 8. READ g50v1, the time.
    exchange_ok(&mut session, &clock, &[0xC0, 0x01, 50, 1, 0x07, 0x01]);

    let expected: BTreeSet<&'static str> = [
        "processing_delay_ms",
        "write_absolute_time",
        "application_iin",
        "current_time",
        "cold_restart",
        "warm_restart",
        "freeze_counter",
        "support_write_analog_dead_bands",
        "begin_write_analog_dead_bands",
        "write_analog_dead_band",
        "end_write_analog_dead_bands",
        "support_assign_class",
        "begin_assign_class",
        "assign_class",
        "end_assign_class",
        "write_device_attr",
        "begin_confirm",
        "event_cleared",
        "end_confirm",
        "on_request_from_idle",
        "on_broadcast",
        "on_solicited_confirm_wait",
        "on_solicited_confirm_timeout",
        "on_solicited_confirmed",
        "on_solicited_confirm_wait_new_request",
        "on_wrong_solicited_confirm_seq",
        "on_unexpected_confirm",
        "on_unsolicited_confirm_wait",
        "on_unsolicited_confirm_timeout",
        "on_unsolicited_confirmed",
        "on_restart_iin_cleared",
        "begin_controls",
        "select_crob",
        "operate_crob",
        "end_controls",
    ]
    .into_iter()
    .collect();

    assert_eq!(*called.lock().unwrap(), expected);
}

/// An enabled task with unsolicited responses over a duplex smaller than the 17-byte null
/// unsolicited response frame, so its first write stalls, with its handles and the peer
fn new_stalled_write_task() -> (
    OutstationRunner<NullApplication>,
    Handles,
    PhysLayer,
    tokio::io::DuplexStream,
) {
    let (task, handle) = new_task(true, NullApplication);
    let (stream, peer) = tokio::io::duplex(4);
    (task, handle, PhysLayer::duplex(stream), peer)
}

#[tokio::test(start_paused = true)]
async fn stalled_write_is_cancelled_immediately_by_run_until() {
    watchdog(async {
        let (mut task, _handle, mut phys, _peer) = new_stalled_write_task();
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<u32>();
        let driver = tokio::spawn(async move {
            let res = task.run_until(&mut phys, None, || cancel_rx).await;
            (task, res)
        });

        // Let the task start writing the NULL unsolicited frame and block on the 4-byte duplex.
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!driver.is_finished());

        // Cancelling unblocks the stalled write immediately without waiting for the peer.
        cancel_tx.send(42).unwrap();
        let (mut task, res) = driver.await.unwrap();
        assert_eq!(res.unwrap(), Ok(42));

        // SessionTeardown reset the task cleanly so a new connection receives a fresh NULL frame.
        let (stream, mut peer) = tokio::io::duplex(64);
        let mut phys2 = PhysLayer::duplex(stream);
        let (cancel_tx2, cancel_rx2) = tokio::sync::oneshot::channel::<()>();
        let driver2 =
            tokio::spawn(async move { task.run_until(&mut phys2, None, || cancel_rx2).await });

        let mut buf = [0u8; 17];
        tokio::io::AsyncReadExt::read_exact(&mut peer, &mut buf)
            .await
            .unwrap();
        assert_eq!(&buf[..2], &[0x05, 0x64]);
        cancel_tx2.send(()).unwrap();
        assert_eq!(driver2.await.unwrap().unwrap(), Ok(()));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn stalled_write_is_cancelled_immediately_by_shutdown_and_disable() {
    for expected in [StopReason::Shutdown, StopReason::Disable] {
        watchdog(async move {
            let (mut task, handle, mut phys, _peer) = new_stalled_write_task();
            let driver = tokio::spawn(async move { task.run(&mut phys, None).await });

            tokio::time::sleep(Duration::from_millis(10)).await;
            assert!(!driver.is_finished());

            match expected {
                StopReason::Shutdown => handle.channel.shutdown(),
                StopReason::Disable => handle.channel.disable(),
            }

            let err = driver.await.unwrap();
            assert!(
                matches!(err, RunError::Stop(reason) if reason == expected),
                "expected {expected:?}, got {err:?}"
            );
        })
        .await;
    }
}

// link control fields without the DIR bit: the function code with the PRM bit, and the FCB and
// FCV bits where named
const UNCONFIRMED_USER_DATA: u8 = 0x44;
const CONFIRMED_USER_DATA: u8 = 0x53;
const RESET_LINK_STATES: u8 = 0x40;
const REQUEST_LINK_STATUS: u8 = 0x49;
const ACK: u8 = 0x00;
const FCB: u8 = 0x20;

/// DELAY_MEASURE with sequence 1
const DELAY_MEASURE: [u8; 2] = [0xC1, 0x17];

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

// catches an outstation that the UDP builder doesn't tell it reads a datagram socket, whose read
// space after an incomplete frame would be too short for a full-size datagram, which truncates it:
// the second request would be lost. The datagrams are those of the frame reader's test of a UDP
// socket with a stream parser, here through the task the builder makes
#[tokio::test]
async fn udp_outstation_with_a_stream_parser_reads_full_size_datagrams_after_part_of_a_frame() {
    watchdog(async {
        let master = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();

        // the smallest fragment size, which one frame carries
        let channel_config = OutstationChannelConfig::default().rx_buffer_size(BufferSize::min());
        let (mut builder, channel) = OutstationBuilder::new(channel_config);
        let database = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(0)));
        builder
            .add_outstation(
                outstation_config(OUTSTATION, MASTER),
                database,
                NullApplication,
            )
            .unwrap();
        let any_port = "127.0.0.1:0".parse().unwrap();
        let udp = OutstationUdpConfig::new(any_port, master.local_addr().unwrap())
            .read_mode(LinkReadMode::Stream);
        channel.enable();
        spawn_null_outstation(builder.udp(udp));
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

/// What a test keeps of its outstation task: the channel and the outstation's handle
struct Handles {
    channel: OutstationChannel,
    outstation: OutstationHandle,
}

fn new_task<A: OutstationApplication>(
    unsolicited: bool,
    application: A,
) -> (OutstationRunner<A>, Handles) {
    let config = OutstationConfig::new(address(OUTSTATION))
        .master_address(address(MASTER))
        .support_unsolicited(unsolicited);
    let database = SharedDatabase::new(Database::new(DatabaseConfig::new(
        EventBufferConfig::all_classes(5),
    )));
    let (mut setup, channel) =
        ChannelSetup::new(OutstationChannelConfig::default().keep_alive(None));
    setup
        .add_outstation(config, database.clone(), application)
        .unwrap();
    channel.enable();
    let task = setup.into_runner(OutstationTransport::stream(LinkErrorMode::Close));
    let outstation = OutstationHandle::new(database, channel.clone());
    (
        task,
        Handles {
            channel,
            outstation,
        },
    )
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
            let res = task.run_until(&mut phys, None, || cancel_rx).await;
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
            task.run_until(&mut phys, None, || cancel_rx).await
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
async fn unsolicited_over_a_small_duplex(
) -> (Handles, DuplexStream, tokio::task::JoinHandle<RunError>) {
    let (mut task, handle) = new_task(true, NullApplication);
    handle.outstation.transaction(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    });
    let (stream, mut peer) = tokio::io::duplex(15);
    let driver = tokio::spawn(async move {
        let mut phys = PhysLayer::duplex(stream);
        task.run(&mut phys, None).await
    });
    enable_unsolicited(&mut peer).await;
    (handle, peer, driver)
}

/// As the master of a session that has just started: confirm the null unsolicited response, then
/// enable unsolicited responses for class 1
async fn enable_unsolicited(peer: &mut DuplexStream) {
    read_frame(peer).await;
    let confirm = segment(UNCONFIRMED_USER_DATA, true, true, 0, &[0xD0, 0x00]);
    peer.write_all(&confirm).await.unwrap();
    let enable = [0xC0, 0x14, 60, 2, 0x06];
    peer.write_all(&segment(UNCONFIRMED_USER_DATA, true, true, 1, &enable))
        .await
        .unwrap();
    let response = user_data(&read_frame(peer).await).unwrap();
    assert_eq!(response.1, [0xC0, 0x81, 0x80, 0x00]);
}

// catches databases that don't share the channel's notification, so that a change to an
// outstation other than the first added, or the lowest address, wakes nothing: its event would go
// out only at the next deadline, and there is none
#[tokio::test(start_paused = true)]
async fn a_change_to_any_outstations_database_wakes_the_channel() {
    watchdog(async {
        const B: u16 = 20;
        let channel_config = OutstationChannelConfig::default().keep_alive(None);
        let (mut setup, channel) = ChannelSetup::new(channel_config);
        let database = || {
            let config = DatabaseConfig::new(EventBufferConfig::all_classes(5));
            SharedDatabase::new(Database::new(config))
        };
        let b_database = database();
        let a = OutstationConfig::new(address(OUTSTATION)).master_address(address(MASTER));
        let b = OutstationConfig::new(address(B))
            .master_address(address(MASTER))
            .support_unsolicited(true);
        setup
            .add_outstation(a, database(), NullApplication)
            .unwrap();
        setup
            .add_outstation(b, b_database.clone(), NullApplication)
            .unwrap();
        let b_handle = OutstationHandle::new(b_database, channel.clone());
        b_handle.transaction(|db| {
            db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        });
        channel.enable();
        let mut task = setup.into_runner(OutstationTransport::stream(LinkErrorMode::Close));
        let (stream, mut peer) = tokio::io::duplex(1024);
        let _driver = tokio::spawn(async move {
            let mut phys = PhysLayer::duplex(stream);
            task.run(&mut phys, None).await
        });

        // B's null unsolicited response, confirmed, then unsolicited responses enabled for class 1
        let to_b = |seq, data: &[u8]| {
            let header = transport_header(true, true, seq);
            segment_frame(0x80 | UNCONFIRMED_USER_DATA, B, MASTER, header, data)
        };
        let null_unsolicited = user_data(&read_frame(&mut peer).await).unwrap();
        assert_eq!(null_unsolicited.1, [0xF0, 0x82, 0x80, 0x00]);
        peer.write_all(&to_b(0, &[0xD0, 0x00])).await.unwrap();
        peer.write_all(&to_b(1, &[0xC0, 0x14, 60, 2, 0x06]))
            .await
            .unwrap();
        let response = user_data(&read_frame(&mut peer).await).unwrap();
        assert_eq!(response.1, [0xC0, 0x81, 0x80, 0x00]);

        // the channel waits with no deadline when B's database changes
        tokio::time::sleep(Duration::from_secs(1)).await;
        let changed = tokio::time::Instant::now();
        change_binary_input(&b_handle);
        let frame = read_frame(&mut peer).await;
        assert_eq!(changed.elapsed(), Duration::ZERO);
        assert_eq!(frame[6..8], B.to_le_bytes());
        assert_eq!(user_data(&frame).unwrap().1[..2], [0xF1, 0x82]);
    })
    .await;
}

/// A change of binary input 0, which reports an event
fn change_binary_input(outstation: &OutstationHandle) {
    outstation.transaction(|db| {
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
    Handles,
    DuplexStream,
    Vec<u8>,
    tokio::task::JoinHandle<RunError>,
) {
    let (handle, mut peer, driver) = unsolicited_over_a_small_duplex().await;
    // binary input 0's event in an unsolicited response, which the peer doesn't confirm
    change_binary_input(&handle.outstation);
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

// catches a driver that cuts a stalled reply short, for a decode level or when the confirm
// timeout passes, which the stall outlasts, and writes it again from its start, so the peer gets
// its first bytes twice, or ends the connection; and one that loses the input the reply held up,
// or handles it after the confirm timeout's retry
#[tokio::test(start_paused = true)]
async fn a_stalled_ack_outlasts_a_decode_level_and_its_input_goes_before_the_retry() {
    watchdog(async {
        let (handle, mut peer, unsolicited, driver) = awaiting_confirm_over_a_small_duplex().await;
        stall_an_ack(&mut peer).await;
        handle
            .channel
            .set_decode_level(AppDecodeLevel::Header.into());
        // the confirm times out 5 s after the unsolicited response went out
        tokio::time::sleep(Duration::from_secs(6)).await;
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

// catches an outstation that, once a stalled reply is written, looks for events to send before
// it handles the input the reply held up: an event that arrived while the reply stalled would go
// out in an unsolicited response ahead of the response to the request the reply acknowledged
#[tokio::test(start_paused = true)]
async fn a_request_acknowledged_by_a_stalled_reply_is_answered_before_an_event_that_arrived_meanwhile(
) {
    watchdog(async {
        let (handle, mut peer, driver) = unsolicited_over_a_small_duplex().await;
        stall_an_ack(&mut peer).await;
        change_binary_input(&handle.outstation);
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
                StopReason::Shutdown => handle.channel.shutdown(),
                StopReason::Disable => handle.channel.disable(),
            }
            // at once: nothing else ends a stalled write
            let stopped = tokio::time::timeout(Duration::from_millis(100), driver).await;
            assert_eq!(stopped.unwrap().unwrap(), RunError::Stop(expected));
        })
        .await;
    }
}

// catches an outstation that logs at a default level instead of the configured one until a handle
// sets one, one that a level set while it sleeps doesn't wake, and one that applies a level set
// earlier than the last. Only the physical part of the level can be read back
#[tokio::test(start_paused = true)]
async fn an_idle_outstation_applies_the_decode_level_last_set() {
    watchdog(async {
        let physical = |physical| DecodeLevel {
            physical,
            ..DecodeLevel::nothing()
        };
        let config =
            OutstationChannelConfig::default().decode_level(physical(PhysDecodeLevel::Length));
        let (setup, channel) = ChannelSetup::<NullApplication>::new(config);
        let mut task = setup.into_runner(OutstationTransport::stream(LinkErrorMode::Close));
        channel.enable();
        let (stream, _peer) = tokio::io::duplex(16);
        let mut phys = PhysLayer::duplex(stream);
        let settle = || tokio::time::sleep(Duration::from_millis(10));
        assert_eq!(task.run_until(&mut phys, None, settle).await, Ok(()));
        assert_eq!(task.phys_level(), PhysDecodeLevel::Length);

        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        let run = tokio::spawn(async move {
            let ended = task.run_until(&mut phys, None, || cancelled).await;
            (ended, task.phys_level())
        });
        // the task sleeps before the levels are set, and the cancellation ends the run without
        // another step, so only the levels can wake it to apply one
        settle().await;
        channel.set_decode_level(physical(PhysDecodeLevel::Nothing));
        channel.set_decode_level(physical(PhysDecodeLevel::Data));
        settle().await;
        cancel.send(()).unwrap();

        assert_eq!(run.await.unwrap(), (Ok(Ok(())), PhysDecodeLevel::Data));
    })
    .await;
}

// catches an outstation that takes a decode level only when nothing is readable: a master that keeps
// the connection readable would hold it off. Here a request is readable as the level is set, and
// the outstation can't write its reply, since nothing reads what already fills the stream
#[tokio::test(start_paused = true)]
async fn a_readable_connection_does_not_hold_off_a_decode_level() {
    watchdog(async {
        let (mut task, handle) = new_task(false, NullApplication);
        let (mut stream, mut peer) = tokio::io::duplex(16);
        stream.write_all(&[0; 16]).await.unwrap();
        let mut phys = PhysLayer::duplex(stream);
        peer.write_all(&from_master(REQUEST_LINK_STATUS))
            .await
            .unwrap();
        handle.channel.set_decode_level(DecodeLevel {
            physical: PhysDecodeLevel::Data,
            ..DecodeLevel::nothing()
        });

        let settle = || tokio::time::sleep(Duration::from_millis(10));
        assert_eq!(task.run_until(&mut phys, None, settle).await, Ok(()));
        assert_eq!(task.phys_level(), PhysDecodeLevel::Data);
    })
    .await;
}

// catches a wait that looks at the deadline before it reads: a confirmation that is readable
// when the outstation wakes at its confirm timeout would be treated as missing, though it
// arrived in time, and the unsolicited response sent again. The master's side is polled first,
// so the confirmation is written before the outstation looks
#[tokio::test(start_paused = true)]
async fn a_confirmation_readable_at_its_deadline_is_read() {
    watchdog(async {
        let (mut task, handle) = new_task(true, NullApplication);
        handle.outstation.transaction(|db| {
            db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        });
        let (stream, mut peer) = tokio::io::duplex(1024);
        let mut phys = PhysLayer::duplex(stream);
        let master_side = async {
            enable_unsolicited(&mut peer).await;
            change_binary_input(&handle.outstation);
            let unsolicited = user_data(&read_frame(&mut peer).await).unwrap();
            assert_eq!(unsolicited.1[..2], [0xF1, 0x82]);
            // the confirm timeout
            tokio::time::sleep(Duration::from_secs(5)).await;
            let confirm = segment(UNCONFIRMED_USER_DATA, true, true, 2, &[0xD1, 0x00]);
            peer.write_all(&confirm).await.unwrap();
            // without the confirmation, the unsolicited response would be sent again at once
            tokio::time::timeout(Duration::from_secs(1), read_frame(&mut peer)).await
        };
        let retry = tokio::select! {
            biased;
            retry = master_side => retry,
            err = task.run(&mut phys, None) => panic!("the run ended: {err:?}"),
        };
        assert!(retry.is_err(), "sent again: {retry:?}");
    })
    .await;
}

// catches an outstation that ignores the fault it reads under `LinkErrorMode::Close`, or a driver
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
