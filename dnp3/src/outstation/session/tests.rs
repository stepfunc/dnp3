// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Tests of the outstation over the database its handles share: callbacks that lock it from inside
//! a session, and a task cancelled while its write stalls

use std::cell::Cell;
use std::collections::BTreeSet;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dnp3_core::driver::{MonotonicTime, Now, Output, ReadStep, ReceiveConfig};
use dnp3_core::outstation::database::{DatabaseOwner, PreparedDatabase};
use dnp3_core::outstation::Outstation;

use super::task::{OutstationSetup, OutstationTask};
use crate::app::attr::{AttrProp, AttrSet, Attribute, OwnedAttrValue, OwnedAttribute, StringAttr};
use crate::app::control::{CommandStatus, Group12Var1};
use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::app::{FunctionCode, RequestHeader, Sequence, Timeout, Timestamp};
use crate::decode::DecodeLevel;
use crate::link::{EndpointAddress, LinkErrorMode};
use crate::outstation::database::{
    Add, AnalogInputConfig, BinaryInputConfig, CounterConfig, DatabaseAccess, DatabaseConfig,
    DatabaseHandle, EventBufferConfig, EventClass, Update, UpdateOptions,
};
use crate::outstation::{
    ApplicationIin, BroadcastAction, BufferState, FreezeIndices, FreezeType, OperateType,
    OutstationApplication, OutstationConfig, OutstationHandle, PointIndices, PointType,
    RequestError, RestartDelay,
};
use crate::phys::{PhysAddr, PhysLayer};
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::test_support::{
    poll_once, segment_frame, transport_header, user_data, watchdog, NullApplication,
    MASTER_USER_DATA,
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

/// Feed `data` from the master to `destination` in a single frame to the core's read arm, which
/// must yield it, and handle it in a single poll
fn run_sync_input<A: OutstationApplication, D: DatabaseAccess>(
    core: &mut Outstation<A, D>,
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
    let Output::Wait { mut read, .. } = core.poll(clock.now()) else {
        panic!("the outstation had something to send before the request arrived");
    };
    let input = loop {
        read = match read.step() {
            ReadStep::Read {
                read: mut space, ..
            } => {
                assert!(!bytes.is_empty(), "the frame carried no request");
                let count = space
                    .space()
                    .iter_mut()
                    .zip(bytes)
                    .map(|(dest, src)| *dest = *src)
                    .count();
                bytes = bytes.get(count..).unwrap_or_default();
                space.received(count, PhysAddr::NONE)
            }
            ReadStep::Input { input, .. } => break input,
            step => panic!("unexpected {step:?}"),
        };
    };
    assert!(poll_once(pin!(input.handle(clock.now()))).is_ready());
}

/// Feed `data` from the master to the outstation
fn input_fragment<A: OutstationApplication, D: DatabaseAccess>(
    core: &mut Outstation<A, D>,
    clock: &TestClock,
    data: &[u8],
) {
    run_sync_input(core, clock, OUTSTATION, data);
}

/// Write every frame of the fragment the core sends next, which must go to the master, returning
/// the fragment
fn send_expect_fragment<A: OutstationApplication, D: DatabaseAccess>(
    core: &mut Outstation<A, D>,
    clock: &TestClock,
) -> Vec<u8> {
    let mut fragment = Vec::new();
    loop {
        let Output::Transmit { tx, .. } = core.poll(clock.now()) else {
            panic!("expected staged fragment");
        };
        let frame = tx.bytes().bytes();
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
    fn get_processing_delay_ms(&self) -> u16 {
        self.touch_db("get_processing_delay_ms");
        0
    }

    async fn write_absolute_time(&mut self, _time: Timestamp) -> Result<(), RequestError> {
        self.touch_db("write_absolute_time");
        Ok(())
    }

    fn get_application_iin(&self) -> ApplicationIin {
        self.touch_db("get_application_iin");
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
        _indices: FreezeIndices,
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
    core: &mut Outstation<A, D>,
    clock: &TestClock,
    req: &[u8],
) {
    input_fragment(core, clock, req);
    let resp = send_expect_fragment(core, clock);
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

    let mut owner = DatabaseOwner::new(DatabaseConfig::new(EventBufferConfig::all_types(10)));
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
    let (database, db) = PreparedDatabase::new(owner).share(|owner| {
        let handle = DatabaseHandle::from_owner(owner);
        (handle.clone(), handle)
    });
    let called = Arc::new(Mutex::new(BTreeSet::new()));
    let callbacks = ReentrantCallbacks::new(db.clone(), called.clone());
    let mut core = Outstation::new(
        &config,
        ReceiveConfig::stream(LinkErrorMode::Close),
        PhysAddr::NONE,
        database,
        callbacks,
        clock.monotonic(),
    );
    core.begin_session(None);

    // 1. NULL unsolicited -> timeout -> second NULL -> confirm.
    assert_eq!(send_expect_fragment(&mut core, &clock)[1], 0x82);
    clock.advance(Duration::from_secs(2));
    assert_eq!(send_expect_fragment(&mut core, &clock)[1], 0x82);
    input_fragment(&mut core, &clock, &[0xD1, 0x00]);

    // 2. DELAY_MEASURE, WRITE g50v1, COLD_RESTART, WARM_RESTART, IMMEDIATE_FREEZE.
    exchange_ok(&mut core, &clock, &[0xC0, 0x17]);
    exchange_ok(
        &mut core,
        &clock,
        &[0xC1, 0x02, 50, 1, 0x07, 0x01, 0, 0, 0, 0, 0, 0],
    );
    exchange_ok(&mut core, &clock, &[0xC2, 0x0D]);
    exchange_ok(&mut core, &clock, &[0xC3, 0x0E]);
    exchange_ok(&mut core, &clock, &[0xC4, 0x07, 20, 0, 0x06]);

    // 3. WRITE analog deadband g34v1, ASSIGN_CLASS, WRITE device attr, WRITE IIN1.7=0.
    exchange_ok(
        &mut core,
        &clock,
        &[0xC5, 0x02, 34, 1, 0x00, 0x00, 0x00, 5, 0],
    );
    exchange_ok(&mut core, &clock, &[0xC6, 0x16, 60, 2, 0x06, 1, 0, 0x06]);
    exchange_ok(
        &mut core,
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
    exchange_ok(&mut core, &clock, &[0xC8, 0x02, 80, 1, 0x00, 7, 7, 0]);

    // 4. SELECT + OPERATE g12v1.
    let crob = [12, 1, 0x17, 1, 0, 0x03, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut select_req = vec![0xC9, 0x03];
    select_req.extend_from_slice(&crob);
    exchange_ok(&mut core, &clock, &select_req);

    let mut operate_req = vec![0xCA, 0x04];
    operate_req.extend_from_slice(&crob);
    exchange_ok(&mut core, &clock, &operate_req);

    // 5. Broadcast RECORD_CURRENT_TIME.
    run_sync_input(&mut core, &clock, BROADCAST, &[0xCB, 0x18]);

    // 6. Class 1 event -> READ -> wrong seq, unexpected unsol confirm, expected confirm.
    db.transaction(|db| {
        db.update(
            0,
            &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
    });
    exchange_ok(&mut core, &clock, &[0xCC, 0x01, 60, 2, 0x06]);
    input_fragment(&mut core, &clock, &[0xCD, 0x00]);
    input_fragment(&mut core, &clock, &[0xDC, 0x00]);
    input_fragment(&mut core, &clock, &[0xCC, 0x00]);

    // 7. Second event -> READ -> interrupt with new request -> READ -> confirm timeout.
    db.transaction(|db| {
        db.update(
            0,
            &BinaryInput::new(false, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
    });
    exchange_ok(&mut core, &clock, &[0xCD, 0x01, 60, 2, 0x06]);
    exchange_ok(&mut core, &clock, &[0xCE, 0x18]);
    exchange_ok(&mut core, &clock, &[0xCF, 0x01, 60, 2, 0x06]);
    clock.advance(Duration::from_secs(2));
    assert!(matches!(core.poll(clock.now()), Output::Wait { .. }));

    let expected: BTreeSet<&'static str> = [
        "get_processing_delay_ms",
        "write_absolute_time",
        "get_application_iin",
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

fn new_stalled_write_task() -> (
    OutstationTask<NullApplication>,
    OutstationHandle,
    PhysLayer,
    tokio::io::DuplexStream,
) {
    let config = OutstationConfig::new(address(OUTSTATION), address(MASTER))
        .unsolicited(true)
        .keep_alive(None);
    let database = DatabaseOwner::new(DatabaseConfig::new(EventBufferConfig::all_types(5)));
    let (setup, handle) = OutstationSetup::new(config, database, DecodeLevel::nothing());

    let task = OutstationTask::with_transport(
        Enabled::Yes,
        ReceiveConfig::stream(LinkErrorMode::Close),
        PhysAddr::NONE,
        setup,
        NullApplication,
    );

    // Duplex buffer smaller than a 17-byte NULL unsolicited link frame so the write stalls.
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
