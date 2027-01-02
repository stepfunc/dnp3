// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Without the feature a group of objects belongs to, a request for one is a request for an object
//! the outstation doesn't know, or doesn't have

#![cfg(not(all(
    feature = "device-attributes",
    feature = "double-bit-inputs",
    feature = "file-transfer",
    feature = "frozen-counters"
)))]

use core::pin::pin;
use core::task::{Context, Poll, Waker};
use core::time::Duration;

use dnp3_core::app::Timestamp;
use dnp3_core::driver::{Action, MonotonicTime, Now, PhysAddr};
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::outstation::database::{
    Add, AnalogInputConfig, BinaryInputConfig, CounterConfig, Database, DatabaseAccess,
    DatabaseConfig, EventBufferConfig,
};
use dnp3_core::outstation::{
    ChannelConfig, FreezeType, Outstation, OutstationApplication, OutstationConfig,
    OutstationSetup, OutstationTransport, PointIndices, RequestError,
};

struct Application;

impl OutstationApplication for Application {
    fn support_assign_class(&mut self) -> bool {
        true
    }

    async fn freeze_counter(
        &mut self,
        _indices: PointIndices,
        _freeze_type: FreezeType,
        _database: &mut impl DatabaseAccess,
    ) -> Result<(), RequestError> {
        panic!("the application was asked to freeze counters")
    }
}

const READ: u8 = 1;
const WRITE: u8 = 2;
const ENABLE_UNSOLICITED: u8 = 20;
const ASSIGN_CLASS: u8 = 22;

const ANALOG_INPUT_0: &[u8] = &[30, 1, 0x00, 0, 0];
const CLASS_1: &[u8] = &[60, 2, 0x06];
const CLEAR_RESTART: &[u8] = &[80, 1, 0x00, 7, 7, 0];
/// a group that no standard object has
const UNKNOWN: u8 = 250;
/// the groups that are features, and whether this build has them
const FEATURES: [(u8, bool); 2] = [
    (0, cfg!(feature = "device-attributes")),
    (70, cfg!(feature = "file-transfer")),
];

/// a group, and its variations
type Group = (u8, &'static [u8]);
/// the static and event groups of the types of point that are features, and whether this build has
/// them
const POINTS: [(Group, Group, bool); 2] = [
    (
        (3, &[0, 1, 2]),
        (4, &[0, 1, 2, 3]),
        cfg!(feature = "double-bit-inputs"),
    ),
    (
        (21, &[0, 1, 2, 5, 6, 9, 10]),
        (23, &[0, 1, 2, 5, 6]),
        cfg!(feature = "frozen-counters"),
    ),
];

const START: MonotonicTime = MonotonicTime::from_elapsed(Duration::ZERO);

fn now() -> Now {
    Now::new(START, None::<Timestamp>)
}

fn crc(bytes: &[u8]) -> [u8; 2] {
    let mut crc = 0u16;
    for byte in bytes {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 0 {
                crc >> 1
            } else {
                (crc >> 1) ^ 0xA6BC
            };
        }
    }
    (!crc).to_le_bytes()
}

/// A request from master 1 to outstation 1024, in one link frame
fn frame(function: u8, objects: &[u8]) -> Vec<u8> {
    let mut data = vec![0xC0, 0xC0, function];
    data.extend(objects);
    let mut frame = vec![
        0x05,
        0x64,
        5 + u8::try_from(data.len()).unwrap(),
        0xC4,
        0,
        4,
        1,
        0,
    ];
    frame.extend(crc(&frame));
    for block in data.chunks(16) {
        frame.extend(block);
        frame.extend(crc(block));
    }
    frame
}

/// What a new outstation with a binary input, a counter and an analog input sends in answer to a request
fn answer(function: u8, objects: &[u8]) -> Vec<u8> {
    let address = EndpointAddress::try_new(1024).unwrap();
    let mut database = Database::new(DatabaseConfig::new(EventBufferConfig::no_events()));
    database.add(0, None, BinaryInputConfig::default());
    database.add(0, None, CounterConfig::default());
    database.add(0, None, AnalogInputConfig::default());
    let mut outstation = Outstation::new(
        &ChannelConfig::default(),
        OutstationSetup::single(OutstationConfig::new(address), database, Application),
        OutstationTransport::stream(LinkErrorMode::Discard),
        START,
    );
    let mut session = outstation.begin_session(None);
    let mut request = Some(frame(function, objects));
    let mut sent = Vec::new();
    // far more polls than an answer takes
    for _ in 0..64 {
        match session.poll(now()) {
            Action::Transmit { tx, .. } => {
                sent.extend(tx.chunk().bytes());
                tx.written(now());
            }
            Action::Input { input, .. } => {
                let handled = pin!(input.handle(now()));
                assert_eq!(
                    handled.poll(&mut Context::from_waker(Waker::noop())),
                    Poll::Ready(())
                );
            }
            Action::Wait { mut read, .. } => {
                let Some(request) = request.take() else {
                    return sent;
                };
                read.space()[..request.len()].copy_from_slice(&request);
                read.received(request.len(), PhysAddr::NONE);
            }
            Action::Close { .. } => panic!("the outstation closed the session"),
        }
    }
    panic!("the outstation never waited for another request");
}

/// A header's qualifier, and what follows it
const HEADERS: &[&[u8]] = &[
    &[0x06],
    &[0x00, 0, 0],
    &[0x00, 0, 0, 1, 1, b'A'],
    &[0x00, 1, 0],
    &[0x01, 0, 0, 0, 0],
    &[0x07, 1],
    &[0x08, 1, 0],
    &[0x17, 1, 0],
    &[0x17, 1, 0, 1, 1, b'A'],
    &[0x28, 1, 0, 0, 0],
    &[0x5B, 1, 0, 0],
    &[0x02, 0],
    &[0xFF],
];

/// A header of `group` alone, and before and after a header that the outstation supports
fn requests(group: u8, supported: &[u8]) -> Vec<Vec<u8>> {
    let mut requests = Vec::new();
    for variation in [0, 1, 2, 3, 4, 5, 6, 7, 8, 240, 254, 255] {
        for header in HEADERS {
            let object = [&[group, variation][..], header].concat();
            requests.push([supported, &object].concat());
            requests.push([&object, supported].concat());
            requests.push(object);
        }
    }
    requests
}

#[test]
fn answers_as_for_an_unknown_object() {
    for (function, supported) in [
        (READ, ANALOG_INPUT_0),
        (WRITE, CLEAR_RESTART),
        (ENABLE_UNSOLICITED, CLEAR_RESTART),
        (ASSIGN_CLASS, CLASS_1),
    ] {
        let unknown = requests(UNKNOWN, supported);
        for (group, _) in FEATURES.iter().filter(|(_, present)| !present) {
            for (request, unknown) in requests(*group, supported).iter().zip(&unknown) {
                assert_eq!(
                    answer(function, request),
                    answer(function, unknown),
                    "function {function}, objects {request:?}"
                );
            }
        }
    }
}

/// where IIN2 is in a response's only frame
const IIN2: usize = 14;

/// The parser knows every type of point in every build, for a master. An outstation without a type
/// reports that it has no such object, and still answers the rest of the request
#[test]
fn has_no_points_of_a_type_left_out() {
    /// the objects up to the first CRC
    const OBJECTS: core::ops::Range<usize> = 15..26;
    /// the bit of IIN2
    const OBJECT_UNKNOWN: u8 = 0x02;

    let all: &[u8] = &[0x06];
    let range: &[u8] = &[0x00, 0, 0];
    let count: &[u8] = &[0x07, 1];
    let without = answer(READ, ANALOG_INPUT_0);
    assert_eq!(without[IIN2], 0);
    let assign = [CLASS_1, &ANALOG_INPUT_0[..1], &[0, 0x06]].concat();
    assert_eq!(answer(ASSIGN_CLASS, &assign)[IIN2], 0);

    for (static_group, event_group, _) in POINTS.iter().filter(|(_, _, present)| !present) {
        for ((group, variations), headers) in
            [(static_group, [all, range]), (event_group, [all, count])]
        {
            for (variation, header) in variations.iter().flat_map(|v| headers.map(|h| (*v, h))) {
                let object = [&[*group, variation][..], header].concat();
                for request in [
                    [&object, ANALOG_INPUT_0].concat(),
                    [ANALOG_INPUT_0, &object].concat(),
                ] {
                    let sent = answer(READ, &request);
                    assert_eq!(sent[IIN2], OBJECT_UNKNOWN, "{request:?}");
                    assert_eq!(sent[OBJECTS], without[OBJECTS], "{request:?}");
                }
            }
        }
        for header in [all, range] {
            let assign = [CLASS_1, &[static_group.0, 0], header].concat();
            let sent = answer(ASSIGN_CLASS, &assign);
            assert_eq!(sent[IIN2], OBJECT_UNKNOWN, "{assign:?}");
        }
    }
}

/// The outstation refuses every freeze itself: the application here panics if it's asked for one
#[cfg(not(feature = "frozen-counters"))]
#[test]
fn refuses_to_freeze_counters() {
    /// the bit of IIN2
    const NO_FUNC_CODE_SUPPORT: u8 = 0x01;
    let counters: &[u8] = &[20, 0, 0x06];
    let schedule: &[u8] = &[50, 2, 0x07, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

    // each function, and the one after it that does the same and isn't answered
    for (function, objects) in [
        (7, counters.to_vec()),
        (9, counters.to_vec()),
        (11, [schedule, counters].concat()),
    ] {
        assert_eq!(answer(function, &objects)[IIN2], NO_FUNC_CODE_SUPPORT);
        assert_eq!(answer(function + 1, &objects), []);
    }
}
