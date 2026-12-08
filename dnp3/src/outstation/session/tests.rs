// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Tests of the outstation's Tokio driver over the database its handles share: callbacks that lock
//! it from inside a session, and the session's races (stalled writes and replies, handle messages,
//! deadlines, connection replacement), on duplex streams and UDP sockets

use std::cell::Cell;
use std::collections::BTreeSet;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dnp3_core::driver::{Action, LinkIdentity, MonotonicTime, Now};
use dnp3_core::outstation::database::Database;
use dnp3_core::outstation::{Outstation, OutstationTransport, Session};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use super::task::{OutstationSetup, OutstationTask};
use crate::app::attr::{AttrProp, AttrSet, Attribute, OwnedAttrValue, OwnedAttribute, StringAttr};
use crate::app::control::{CommandStatus, Group12Var1};
use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::app::{BufferSize, FunctionCode, RequestHeader, Sequence, Timeout, Timestamp};
use crate::decode::DecodeLevel;
use crate::link::{EndpointAddress, LinkErrorMode, LinkReadMode};
use crate::outstation::database::{
    Add, AnalogInputConfig, BinaryInputConfig, CounterConfig, DatabaseAccess, DatabaseConfig,
    DatabaseHandle, EventBufferConfig, EventClass, Update, UpdateOptions,
};
use crate::outstation::{
    ApplicationIin, BroadcastAction, BufferState, FreezeType, OperateType, OutstationApplication,
    OutstationConfig, OutstationHandle, PointIndices, PointType, RequestError, RestartDelay,
};
use crate::phys::{PhysAddr, PhysLayer};
use crate::udp::OutstationUdpConfig;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::test_support::{
    link_frame, outstation_builder, outstation_config, poll_once, segment_frame,
    spawn_null_outstation, transport_header, user_data, watchdog, NullApplication,
    LINK_HEADER_LENGTH, MASTER_USER_DATA, MAX_APP_BYTES_PER_FRAME, MAX_LINK_FRAME_LENGTH,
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

/// Every outside-the-lock callback calls `transaction` on a cloned `DatabaseHandle` and records
/// its name in `called`, proving none of them hold the DB mutex.
#[derive(Clone)]
struct ReentrantCallbacks {
    db: DatabaseHandle,
    called: Arc<Mutex<BTreeSet<&'static str>>>,
}

impl ReentrantCallbacks {
    fn new(db: DatabaseHandle, called: Arc<Mutex<BTreeSet<&'static str>>>) -> Self {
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
    let config = OutstationConfig::new(address(OUTSTATION), address(MASTER))
        .unsolicited(true)
        .broadcast(true)
        .keep_alive(None)
        .confirm_timeout(Timeout::from_secs(2).unwrap());

    let mut owner = Database::new(DatabaseConfig::new(EventBufferConfig::all_types(10)));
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
    let db = DatabaseHandle::new(owner);
    let database = db.clone();
    let called = Arc::new(Mutex::new(BTreeSet::new()));
    let callbacks = ReentrantCallbacks::new(db.clone(), called.clone());
    let mut core = Outstation::new(
        &config,
        OutstationTransport::stream(LinkErrorMode::Close),
        database,
        callbacks,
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
    assert!(matches!(session.poll(clock.now()), Action::Wait { .. }));

    let expected: BTreeSet<&'static str> = [
        "processing_delay_ms",
        "write_absolute_time",
        "application_iin",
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
/// unsolicited response frame, so its first write stalls, with its handle and the peer
fn new_stalled_write_task() -> (
    OutstationTask<NullApplication>,
    OutstationHandle,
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
            let res = task.run_until(&mut phys, None, cancel_rx).await;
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
            tokio::spawn(async move { task.run_until(&mut phys2, None, cancel_rx2).await });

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
                StopReason::Shutdown => handle.shutdown(),
                StopReason::Disable => handle.disable().await.unwrap(),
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
    let task = setup.into_task(
        Enabled::Yes,
        OutstationTransport::stream(LinkErrorMode::Close),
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

// catches an outstation that, once a stalled reply is written, looks for events to send before
// it handles the input the reply held up: an event that arrived while the reply stalled would go
// out in an unsolicited response ahead of the response to the request the reply acknowledged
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

// catches a driver that doesn't race a stalled reply against the deadline the outstation offers
// with it, so a peer that stops reading holds up the confirm timeout forever, or that goes on
// with the connection once the deadline cut the reply short, which would write the next frame
// after half a reply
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

// catches a driver that checks a reply's deadline before the write it races: a peer that reads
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

// catches a step that polls the outstation, which hands over input it already holds, after a stop
// was requested:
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
/// stops its outstation as `stop` says
#[derive(Clone)]
struct SlowStop {
    timeouts: Arc<AtomicUsize>,
    handle: Arc<std::sync::Mutex<Option<OutstationHandle>>>,
    stop: StopReason,
}

impl OutstationApplication for SlowStop {
    async fn end_controls(&mut self, _database: &mut impl DatabaseAccess) {
        tokio::time::sleep(Duration::from_secs(6)).await;
        let handle = self.handle.lock().unwrap().take();
        if let Some(handle) = handle {
            match self.stop {
                StopReason::Shutdown => handle.shutdown(),
                StopReason::Disable => handle.disable().await.unwrap(),
            }
        }
    }

    fn on_unsolicited_confirm_timeout(&mut self, _ecsn: Sequence, _retry: bool) {
        self.timeouts.fetch_add(1, Ordering::Relaxed);
    }
}

// catches a step that polls the core before it checks for a shutdown, or before it takes a queued
// disable: a confirm timeout that passed while the application handled a request would be
// reported to it after it stopped the outstation
#[tokio::test(start_paused = true)]
async fn no_confirm_timeout_is_reported_after_a_stop_requested_while_handling_input() {
    for stop in [StopReason::Shutdown, StopReason::Disable] {
        watchdog(async move {
            let timeouts = Arc::new(AtomicUsize::new(0));
            let slot = Arc::new(std::sync::Mutex::new(None));
            let application = SlowStop {
                timeouts: timeouts.clone(),
                handle: slot.clone(),
                stop,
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
            assert_eq!(stopped, RunError::Stop(stop), "{stop:?}");
            assert_eq!(timeouts.load(Ordering::Relaxed), 0, "{stop:?}");
        })
        .await;
    }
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
