// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Requests and responses that tests in several files send or expect

use core::ops::Range;

use crate::app::{BufferSize, FunctionCode};

/// CONFIRM of a solicited response
pub(crate) const fn confirm(seq: u8) -> [u8; 2] {
    [0xC0 | seq, 0x00]
}

/// CONFIRM of an unsolicited response
pub(crate) const fn unsolicited_confirm(seq: u8) -> [u8; 2] {
    [0xD0 | seq, 0x00]
}

pub(crate) const fn record_current_time(seq: u8) -> [u8; 2] {
    [0xC0 | seq, 0x18]
}

pub(crate) const fn delay_measure(seq: u8) -> [u8; 2] {
    [0xC0 | seq, 0x17]
}

/// a request with a function code the outstation doesn't know, answered with IIN2.0, which a
/// broadcast of reports only with IIN1.0 in the next response
pub(crate) const UNKNOWN_FUNCTION: &[u8] = &[0xC0, 0x70];

/// READ class 0
pub(crate) const fn read_class_0(seq: u8) -> [u8; 5] {
    [0xC0 | seq, 0x01, 60, 1, 0x06]
}

/// READ class 1
pub(crate) const fn read_class_1(seq: u8) -> [u8; 5] {
    [0xC0 | seq, 0x01, 60, 2, 0x06]
}

/// READ class 3
pub(crate) const fn read_class_3(seq: u8) -> [u8; 5] {
    [0xC0 | seq, 0x01, 60, 4, 0x06]
}

/// an application request of `function` with sequence number `seq` and the object headers
pub(crate) fn app_request(function: FunctionCode, seq: u8, headers: &[&[u8]]) -> Vec<u8> {
    let mut bytes = vec![0xC0 | seq, function.as_u8()];
    for header in headers {
        bytes.extend_from_slice(header);
    }
    bytes
}

/// a READ with sequence number 0 of the object headers
pub(crate) fn read(headers: &[&[u8]]) -> Vec<u8> {
    app_request(FunctionCode::Read, 0, headers)
}

/// object headers that requests in several files name
pub(crate) mod header {
    /// g1v0, binary inputs, all objects
    pub(crate) const ALL_BINARY: &[u8] = &[1, 0, 0x06];
    /// g20v0, counters, all objects
    pub(crate) const ALL_COUNTERS: &[u8] = &[20, 0, 0x06];
    /// g60v1, class 0
    pub(crate) const CLASS_0: &[u8] = &[60, 1, 0x06];
    /// g60v2, class 1
    pub(crate) const CLASS_1: &[u8] = &[60, 2, 0x06];
    /// g60v3, class 2
    pub(crate) const CLASS_2: &[u8] = &[60, 3, 0x06];
    /// g60v4, class 3
    pub(crate) const CLASS_3: &[u8] = &[60, 4, 0x06];
    /// g0v254, every attribute of every set
    pub(crate) const ALL_ATTRIBUTES: &[u8] = &[0, 254, 0x06];
    /// g50v1, the absolute time, with a 1-byte count of 1
    pub(crate) const TIME: &[u8] = &[50, 1, 0x07, 1];
}

/// ENABLE_UNSOLICITED for classes 1, 2 and 3
pub(crate) const ENABLE_UNSOLICITED_SEQ_0: &[u8] = &[
    0xC0, 0x14, 0x3C, 0x02, 0x06, 0x3C, 0x03, 0x06, 0x3C, 0x04, 0x06,
];

/// ENABLE_UNSOLICITED for class 2 only
pub(crate) const ENABLE_UNSOLICITED_CLASS_2_SEQ_0: &[u8] = &[0xC0, 0x14, 0x3C, 0x03, 0x06];

/// bits of IIN1
pub(crate) mod iin1 {
    /// IIN1.0, all stations
    pub(crate) const BROADCAST: u8 = 0x01;
    /// IIN1.1, class 1 events
    pub(crate) const CLASS_1: u8 = 0x02;
    /// IIN1.2, class 2 events
    pub(crate) const CLASS_2: u8 = 0x04;
    /// IIN1.3, class 3 events
    pub(crate) const CLASS_3: u8 = 0x08;
    /// IIN1.4, the outstation needs the time
    pub(crate) const NEED_TIME: u8 = 0x10;
    /// IIN1.5, some points are under local control
    pub(crate) const LOCAL_CONTROL: u8 = 0x20;
    /// IIN1.6, device trouble
    pub(crate) const DEVICE_TROUBLE: u8 = 0x40;
    /// IIN1.7, device restart
    pub(crate) const RESTART: u8 = 0x80;
}

/// bits of IIN2
pub(crate) mod iin2 {
    /// IIN2.0, function code not supported
    pub(crate) const NO_FUNC_CODE_SUPPORT: u8 = 0x01;
    /// IIN2.1, object unknown
    pub(crate) const OBJECT_UNKNOWN: u8 = 0x02;
    /// IIN2.2, parameter error
    pub(crate) const PARAMETER_ERROR: u8 = 0x04;
    /// IIN2.3, event buffer overflow
    pub(crate) const EVENT_BUFFER_OVERFLOW: u8 = 0x08;
    /// IIN2.5, the configuration is corrupt
    pub(crate) const CONFIG_CORRUPT: u8 = 0x20;
}

// application control fields of the responses in a series, to which the sequence number is added
pub(crate) const FIR_FIN: u8 = 0xC0;
pub(crate) const FIR_FIN_CON: u8 = 0xE0;
pub(crate) const FIR_CON: u8 = 0xA0;
pub(crate) const CON: u8 = 0x20;
pub(crate) const FIN: u8 = 0x40;
pub(crate) const FIN_CON: u8 = 0x60;

/// the header of a solicited response with the application control field `control` (FIR, FIN,
/// CON and the sequence number)
pub(crate) const fn response_header(control: u8, iin1: u8, iin2: u8) -> [u8; 4] {
    [control, 0x81, iin1, iin2]
}

/// the header of a solicited response with FIR and FIN, and CON if `con`
pub(crate) const fn solicited(seq: u8, con: bool, iin1: u8, iin2: u8) -> [u8; 4] {
    let con = if con { 0x20 } else { 0x00 };
    response_header(0xC0 | con | seq, iin1, iin2)
}

/// the response with CON to a READ, with the true events of the binary inputs at `indices`
pub(crate) fn g2v1_response(seq: u8, iin1: u8, iin2: u8, indices: Range<u16>) -> Vec<u8> {
    with_objects(solicited(seq, true, iin1, iin2), &g2v1_events(indices))
}

/// a solicited response without objects or CON, whose IIN1 has only the restart bit
pub(crate) const fn empty_response(seq: u8, iin2: u8) -> [u8; 4] {
    solicited(seq, false, iin1::RESTART, iin2)
}

/// a request or response header followed by `objects`
pub(crate) fn with_objects<const N: usize>(header: [u8; N], objects: &[u8]) -> Vec<u8> {
    let mut bytes = header.to_vec();
    bytes.extend_from_slice(objects);
    bytes
}

/// ENABLE_UNSOLICITED of the classes 1, 2 and 3 that `classes` names
pub(crate) fn enable_unsolicited(seq: u8, classes: [bool; 3]) -> Vec<u8> {
    for_classes(FunctionCode::EnableUnsolicited, seq, classes)
}

/// DISABLE_UNSOLICITED of the classes 1, 2 and 3 that `classes` names
pub(crate) fn disable_unsolicited(seq: u8, classes: [bool; 3]) -> Vec<u8> {
    for_classes(FunctionCode::DisableUnsolicited, seq, classes)
}

/// a request of `function` with a header for each of the classes 1, 2 and 3 that `classes` names
fn for_classes(function: FunctionCode, seq: u8, classes: [bool; 3]) -> Vec<u8> {
    let mut bytes = vec![0xC0 | seq, function.as_u8()];
    for (variation, named) in [2, 3, 4].into_iter().zip(classes) {
        if named {
            bytes.extend_from_slice(&[60, variation, 0x06]);
        }
    }
    bytes
}

/// a null unsolicited response with the restart IIN
pub(crate) const fn null_unsolicited(seq: u8) -> [u8; 4] {
    [0xF0 | seq, 0x82, 0x80, 0x00]
}

/// an unsolicited response with FIR, FIN and CON
pub(crate) fn unsolicited(seq: u8, iin1: u8, objects: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0xF0 | seq, 0x82, iin1, 0x00];
    bytes.extend_from_slice(objects);
    bytes
}

/// control status codes
pub(crate) mod status {
    pub(crate) const SUCCESS: u8 = 0;
    pub(crate) const TIMEOUT: u8 = 1;
    pub(crate) const NO_SELECT: u8 = 2;
    pub(crate) const NOT_SUPPORTED: u8 = 4;
    pub(crate) const TOO_MANY_OPS: u8 = 8;
}

/// g41v2 at `index` with value 513 and `status`, with a 1-byte count and index
pub(crate) const fn g41v2_object(index: u8, status: u8) -> [u8; 8] {
    [41, 2, 0x17, 0x01, index, 0x01, 0x02, status]
}

/// a request of `count` g41v2 controls with a 1-byte count and index: value 513 at indices 0 to
/// `count - 1`, status SUCCESS
pub(crate) fn counted_g41v2_request(seq: u8, function: FunctionCode, count: u8) -> Vec<u8> {
    let mut request = vec![0xC0 | seq, function.as_u8(), 41, 2, 0x17, count];
    for index in 0..count {
        request.extend_from_slice(&[index, 0x01, 0x02, 0x00]);
    }
    request
}

/// a request for g41v2 at `index` with value 513
pub(crate) fn g41v2_control(function: FunctionCode, seq: u8, index: u8) -> Vec<u8> {
    with_objects(
        [0xC0 | seq, function.as_u8()],
        &g41v2_object(index, status::SUCCESS),
    )
}

/// the response with `iin1`, and CON if `con`, to a g41v2 control at index 7, with `status`
pub(crate) fn control_response(con: bool, seq: u8, iin1: u8, status: u8) -> Vec<u8> {
    with_objects(solicited(seq, con, iin1, 0), &g41v2_object(7, status))
}

/// the response with the restart IIN to a g41v2 control at index 7, with `status`
pub(crate) fn g41v2_response(seq: u8, status: u8) -> Vec<u8> {
    control_response(false, seq, iin1::RESTART, status)
}

/// a response header and a g2v1 header leave room for this many 3-byte events in a minimum
/// fragment
pub(crate) const EVENTS_IN_MIN_FRAGMENT: u16 = 80;

/// g2v1 events for the indices, each with flags ONLINE and state true
pub(crate) fn g2v1_events(indices: Range<u16>) -> Vec<u8> {
    let events: Vec<_> = indices.map(|index| (index, true)).collect();
    g2v1_of(&events)
}

/// g2v1 events of binary inputs, each `(index, value)` with flags ONLINE, in one header
pub(crate) fn g2v1_of(events: &[(u16, bool)]) -> Vec<u8> {
    let mut bytes = vec![0x02, 0x01, 0x28];
    bytes.extend(u16::try_from(events.len()).unwrap().to_le_bytes());
    for (index, value) in events {
        bytes.extend(index.to_le_bytes());
        bytes.push(if *value { 0x81 } else { 0x01 });
    }
    bytes
}

/// the flags of a point that has never been updated: RESTART
pub(crate) const RESTART_FLAG: u8 = 0x02;

/// a g1v2 header with a 2-byte start and stop
pub(crate) fn g1v2(start: u16, stop: u16) -> Vec<u8> {
    let mut header = vec![0x01, 0x02, 0x01];
    header.extend(start.to_le_bytes());
    header.extend(stop.to_le_bytes());
    header
}

/// g1v2 values from `start` with a 2-byte start and stop, one flags byte per value
#[expect(
    clippy::arithmetic_side_effects,
    reason = "tests pass at least one value, and indices that fit"
)]
pub(crate) fn g1v2_values(start: u16, flags: &[u8]) -> Vec<u8> {
    let stop = start + u16::try_from(flags.len()).unwrap() - 1;
    let mut bytes = g1v2(start, stop);
    bytes.extend_from_slice(flags);
    bytes
}

/// g80v1, IIN bits `start` to `stop` with an 8-bit start and stop, packed in `bits`
pub(crate) fn g80v1(start: u8, stop: u8, bits: &[u8]) -> Vec<u8> {
    let mut bytes = vec![80, 1, 0x00, start, stop];
    bytes.extend_from_slice(bits);
    bytes
}

/// g50v1, the absolute time `time` (48 bits), with a 1-byte count of 1
pub(crate) fn g50v1(time: u64) -> Vec<u8> {
    let mut bytes = vec![50, 1, 0x07, 1];
    bytes.extend_from_slice(&time.to_le_bytes()[..6]);
    bytes
}

/// g52v2, the processing delay in a DELAY_MEASURE response, in milliseconds
pub(crate) const fn g52v2(delay: u16) -> [u8; 6] {
    let [low, high] = delay.to_le_bytes();
    [0x34, 0x02, 0x07, 0x01, low, high]
}

/// the longest octet string event a fragment of the smallest buffer holds, after the response
/// header and its own 7 bytes of header and index
pub(crate) const LONGEST_IN_MIN: usize = <BufferSize>::MIN - 4 - 7;

/// the bytes of octet string `index` when it's `len` bytes long
pub(crate) fn octets(index: u16, len: usize) -> Vec<u8> {
    vec![0xA0 | index.to_le_bytes()[0]; len]
}

/// the g111 header and event of octet string `index`, `len` bytes long
pub(crate) fn g111_event(index: u16, len: usize) -> Vec<u8> {
    let mut bytes = vec![111, u8::try_from(len).unwrap(), 0x28, 1, 0];
    bytes.extend(index.to_le_bytes());
    bytes.extend(octets(index, len));
    bytes
}

/// a visible string attribute in the default set
pub(crate) fn encode_string(variation: u8, value: &str) -> Vec<u8> {
    let mut bytes = vec![0x00, variation, 0x00, 0x00, 0x00, 0x01];
    bytes.push(value.len().try_into().unwrap());
    bytes.extend_from_slice(value.as_bytes());
    bytes
}
