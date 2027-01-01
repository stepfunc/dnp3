// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Without the feature a group of objects belongs to, a request for one is a request for an object
//! the outstation doesn't know

#![cfg(not(all(feature = "device-attributes", feature = "file-transfer")))]

use core::pin::pin;
use core::task::{Context, Poll, Waker};
use core::time::Duration;

use dnp3_core::app::Timestamp;
use dnp3_core::driver::{Action, MonotonicTime, Now, PhysAddr};
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::outstation::database::{
    Add, AnalogInputConfig, Database, DatabaseConfig, EventBufferConfig,
};
use dnp3_core::outstation::{
    ChannelConfig, Outstation, OutstationApplication, OutstationConfig, OutstationSetup,
    OutstationTransport,
};

struct Application;

impl OutstationApplication for Application {}

const READ: u8 = 1;
const WRITE: u8 = 2;
const ENABLE_UNSOLICITED: u8 = 20;
const ASSIGN_CLASS: u8 = 22;

const ANALOG_INPUT_0: &[u8] = &[30, 1, 0x00, 0, 0];
const CLEAR_RESTART: &[u8] = &[80, 1, 0x00, 7, 7, 0];
/// a group that no standard object has
const UNKNOWN: u8 = 250;
/// the groups that are features, and whether this build has them
const FEATURES: [(u8, bool); 2] = [
    (0, cfg!(feature = "device-attributes")),
    (70, cfg!(feature = "file-transfer")),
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

/// What a new outstation with an analog input sends in answer to a request
fn answer(function: u8, objects: &[u8]) -> Vec<u8> {
    let address = EndpointAddress::try_new(1024).unwrap();
    let mut database = Database::new(DatabaseConfig::new(EventBufferConfig::no_events()));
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
        (ASSIGN_CLASS, CLEAR_RESTART),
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
