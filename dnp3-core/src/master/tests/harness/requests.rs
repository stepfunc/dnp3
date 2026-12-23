// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Requests the master suites expect the master to send, and responses they answer them with
//!
//! Every request here is written byte for byte, not with the writers the master uses, so a writer
//! that puts a header in the wrong place or order fails the suites as well as its own unit tests.
//! A response is only a stimulus, so a free-format one is written with the master's writer.

use scursor::WriteCursor;

use crate::app::format::free_format::FreeFormat;
use crate::app::format::write::HeaderWriter;
use crate::app::EventClasses;
use crate::app::{ControlField, FunctionCode, Iin, Iin1, Iin2, Sequence};
use crate::master::test_fixtures::{g50_count_of_one, SYSTEM_TIME};
use crate::master::{Classes, FileCredentials, ReadRequest};

/// A request from the master with sequence `seq`, in one fragment, with `function` and `objects`
fn request(seq: Sequence, function: FunctionCode, objects: &[u8]) -> Vec<u8> {
    let mut request = vec![ControlField::request(seq).to_u8(), function.as_u8()];
    request.extend_from_slice(objects);
    request
}

/// The g60 headers of `classes`, each for all objects: the event classes in order, then class 0, as
/// the master writes them
fn class_headers(classes: Classes) -> Vec<u8> {
    let events = classes.events;
    let selected = [
        (events.class1, 2),
        (events.class2, 3),
        (events.class3, 4),
        (classes.class0, 1),
    ];
    selected
        .into_iter()
        .filter(|(selected, _)| *selected)
        .flat_map(|(_, variation)| [60, variation, 0x06])
        .collect()
}

/// One event class (1-3), or class 0 for 0
pub(crate) fn class(class: u8) -> Classes {
    Classes::new(
        class == 0,
        EventClasses::new(class == 1, class == 2, class == 3),
    )
}

/// A READ of `classes`
pub(crate) fn class_scan_request(classes: Classes, seq: Sequence) -> Vec<u8> {
    request(seq, FunctionCode::Read, &class_headers(classes))
}

/// A read of class 0
pub(crate) fn class_0() -> ReadRequest {
    ReadRequest::new().add_classes(Classes::class0())
}

/// The request of [`class_0`]
pub(crate) fn class_0_request(seq: Sequence) -> Vec<u8> {
    class_scan_request(class(0), seq)
}

/// A READ of every class, as the default startup integrity scan sends: g60v2, v3, v4 and then v1,
/// each for all objects
pub(crate) fn integrity_poll_request(seq: Sequence) -> Vec<u8> {
    request(
        seq,
        FunctionCode::Read,
        &[60, 2, 0x06, 60, 3, 0x06, 60, 4, 0x06, 60, 1, 0x06],
    )
}

/// `function`, ENABLE_UNSOLICITED or DISABLE_UNSOLICITED, for the event classes `events`
pub(crate) fn unsolicited_request(
    function: FunctionCode,
    events: EventClasses,
    seq: Sequence,
) -> Vec<u8> {
    request(seq, function, &class_headers(Classes::new(false, events)))
}

/// The g60 headers of the three event classes, each for all objects
const ALL_EVENT_CLASSES: [u8; 9] = [60, 2, 0x06, 60, 3, 0x06, 60, 4, 0x06];

/// DISABLE_UNSOLICITED for the three event classes, as the master sends by default
pub(crate) fn disable_unsol_request(seq: Sequence) -> Vec<u8> {
    request(seq, FunctionCode::DisableUnsolicited, &ALL_EVENT_CLASSES)
}

/// ENABLE_UNSOLICITED for the three event classes, as the master sends by default
pub(crate) fn enable_unsol_request(seq: Sequence) -> Vec<u8> {
    request(seq, FunctionCode::EnableUnsolicited, &ALL_EVENT_CLASSES)
}

/// A WRITE of IIN1.7 = 0, which clears the restart IIN: g80v1 with a 1-byte start-stop of 7 to 7
pub(crate) fn clear_restart_iin(seq: Sequence) -> Vec<u8> {
    request(seq, FunctionCode::Write, &[80, 1, 0x00, 7, 7, 0x00])
}

/// RECORD_CURRENT_TIME, which has no objects
pub(crate) fn record_current_time(seq: Sequence) -> Vec<u8> {
    request(seq, FunctionCode::RecordCurrentTime, &[])
}

/// DELAY_MEASURE, which has no objects
pub(crate) fn delay_measure(seq: Sequence) -> Vec<u8> {
    request(seq, FunctionCode::DelayMeasure, &[])
}

/// A WRITE of [`SYSTEM_TIME`] as the last recorded time, g50v3
pub(crate) fn write_last_recorded_time(seq: Sequence) -> Vec<u8> {
    write_system_time(seq, 3)
}

/// A WRITE of [`SYSTEM_TIME`] as the absolute time, g50v1
pub(crate) fn write_absolute_time(seq: Sequence) -> Vec<u8> {
    write_system_time(seq, 1)
}

/// A WRITE of [`SYSTEM_TIME`] as g50 `variation`, with a one-byte count of one
fn write_system_time(seq: Sequence, variation: u8) -> Vec<u8> {
    let objects = g50_count_of_one(variation, SYSTEM_TIME.raw_value());
    request(seq, FunctionCode::Write, &objects)
}

/// `function` with one CROB that latches output 3 on, pulsed once for 1000 ms on and 1000 ms off:
/// g12v1 with a two-byte count of one and a two-byte index
pub(crate) fn latch_on_3_request(function: FunctionCode, seq: u8) -> Vec<u8> {
    let crob = [
        12, 1, 0x28, 1, 0, 3, 0, // header, count and index
        0x03, 1, 0xE8, 0x03, 0, 0, 0xE8, 0x03, 0, 0, 0x00, // LATCH_ON, count, on, off, status
    ];
    request(Sequence::new(seq), function, &crob)
}

/// OPEN_FILE of `name` with the master's request ID and no time of creation: one g70v3 in free
/// format, whose fixed fields end 26 bytes in, where the name starts
pub(crate) fn open_file_request(seq: u8, name: &str, open: OpenFields) -> Vec<u8> {
    let name_size = u16::try_from(name.len()).unwrap();
    let mut object = Vec::new();
    object.extend_from_slice(&26u16.to_le_bytes());
    object.extend_from_slice(&name_size.to_le_bytes());
    object.extend_from_slice(&[0; 6]); // time of creation
    object.extend_from_slice(&open.permissions.to_le_bytes());
    object.extend_from_slice(&open.auth_key.to_le_bytes());
    object.extend_from_slice(&open.file_size.to_le_bytes());
    object.extend_from_slice(&open.mode.to_le_bytes());
    object.extend_from_slice(&open.max_block_size.to_le_bytes());
    object.extend_from_slice(b"SF"); // the request ID
    object.extend_from_slice(name.as_bytes());
    request(
        Sequence::new(seq),
        FunctionCode::OpenFile,
        &free_format(70, 3, &object),
    )
}

/// The fields of an [`open_file_request`] a test chooses
pub(crate) struct OpenFields {
    pub(crate) auth_key: u32,
    pub(crate) file_size: u32,
    /// 1 to read, 2 to write, 3 to append
    pub(crate) mode: u16,
    pub(crate) max_block_size: u16,
    /// 0x01FF for every permission
    pub(crate) permissions: u16,
}

/// AUTHENTICATE_FILE request for user "user" and password "pass" with sequence 0
pub(crate) const AUTH_REQUEST: &[u8] = &[
    0xC0, 0x1D, 70, 2, 0x5B, 0x01, 0x14, 0x00, // header, length = 20
    0x0C, 0x00, 0x04, 0x00, // user name offset and size
    0x10, 0x00, 0x04, 0x00, // password offset and size
    0x00, 0x00, 0x00, 0x00, // auth key
    b'u', b's', b'e', b'r', b'p', b'a', b's', b's',
];

/// The credentials [`AUTH_REQUEST`] sends
pub(crate) fn credentials() -> FileCredentials {
    FileCredentials {
        user_name: "user".to_string(),
        password: "pass".to_string(),
    }
}

/// CLOSE_FILE of `handle` with the control field `control`, written out literally
pub(crate) fn close_file_request(control: u8, handle: u32) -> Vec<u8> {
    let mut bytes = vec![
        control, 0x1A, 70, 4, 0x5B, 0x01, 0x0D, 0x00, // header, length = 13
    ];
    bytes.extend_from_slice(&handle.to_le_bytes());
    bytes.extend_from_slice(&[
        0x00, 0x00, 0x00, 0x00, // file size
        0x00, 0x00, // max block size
        b'S', b'F', // request id
        0x00, // status code (success)
    ]);
    bytes
}

/// WRITE of `block`, whose top bit marks the last, of the file with `handle`, with `data`: one
/// g70v5 in free format
pub(crate) fn write_file_block_request(seq: u8, handle: u32, block: u32, data: &[u8]) -> Vec<u8> {
    let mut object = handle.to_le_bytes().to_vec();
    object.extend_from_slice(&block.to_le_bytes());
    object.extend_from_slice(data);
    request(
        Sequence::new(seq),
        FunctionCode::Write,
        &free_format(70, 5, &object),
    )
}

/// GET_FILE_INFO of `name`: one g70v7 in free format with no type, size, time of creation or
/// permissions and the request ID 0xCAFE, whose fixed fields end 20 bytes in, where the name starts
pub(crate) fn get_file_info_request(seq: u8, name: &str) -> Vec<u8> {
    let mut object = vec![20, 0];
    object.extend_from_slice(&u16::try_from(name.len()).unwrap().to_le_bytes());
    object.extend_from_slice(&[0; 14]);
    object.extend_from_slice(&[0xFE, 0xCA]);
    object.extend_from_slice(name.as_bytes());
    request(
        Sequence::new(seq),
        FunctionCode::GetFileInfo,
        &free_format(70, 7, &object),
    )
}

/// A READ of `block` of the file with `handle`: one g70v5 in free format, without data
pub(crate) fn read_file_block_request(seq: u8, handle: u32, block: u32) -> Vec<u8> {
    let mut object = handle.to_le_bytes().to_vec();
    object.extend_from_slice(&block.to_le_bytes());
    request(
        Sequence::new(seq),
        FunctionCode::Read,
        &free_format(70, 5, &object),
    )
}

/// One object of `group` and `variation` with a one-byte count of one and its two-byte size
pub(crate) fn free_format(group: u8, variation: u8, object: &[u8]) -> Vec<u8> {
    let size = u16::try_from(object.len()).unwrap();
    let mut header = vec![group, variation, 0x5B, 1];
    header.extend_from_slice(&size.to_le_bytes());
    header.extend_from_slice(object);
    header
}

pub(crate) fn solicited_confirm(seq: Sequence) -> Vec<u8> {
    request(seq, FunctionCode::Confirm, &[])
}

pub(crate) fn unsol_confirm(seq: Sequence) -> Vec<u8> {
    vec![
        ControlField::unsolicited(seq).to_u8(),
        FunctionCode::Confirm.as_u8(),
    ]
}

// ---------- responses ----------

/// A response fragment with this control field, IIN and objects: an UNSOLICITED_RESPONSE if the
/// control field has UNS set, and a RESPONSE otherwise
pub(crate) fn response(control: ControlField, iin: Iin, objects: &[u8]) -> Vec<u8> {
    let function = if control.uns {
        FunctionCode::UnsolicitedResponse
    } else {
        FunctionCode::Response
    };
    let mut response = vec![
        control.to_u8(),
        function.as_u8(),
        iin.iin1.value,
        iin.iin2.value,
    ];
    response.extend_from_slice(objects);
    response
}

pub(crate) fn empty_response(seq: Sequence) -> Vec<u8> {
    empty_response_custom_iin(seq, Iin::default())
}

pub(crate) fn empty_response_custom_iin(seq: Sequence, iin: Iin) -> Vec<u8> {
    response(ControlField::response(seq, true, true, false), iin, &[])
}

/// A response with sequence `seq` that carries one free-format object
pub(crate) fn free_format_response<T: FreeFormat>(seq: Sequence, object: &T) -> Vec<u8> {
    let mut buffer = [0; 512];
    let mut cursor = WriteCursor::new(&mut buffer);
    HeaderWriter::new(&mut cursor)
        .write_free_format(object)
        .unwrap();
    let control = ControlField::response(seq, true, true, false);
    response(control, Iin::default(), cursor.written())
}

/// The response to a delay measurement with sequence `seq`, with the outstation's delay: g52v2
/// with a count of one
pub(crate) fn delay_measure_response(seq: Sequence, delay_ms: u16) -> Vec<u8> {
    let [low, high] = delay_ms.to_le_bytes();
    response(
        ControlField::response(seq, true, true, false),
        Iin::default(),
        &[52, 2, 0x07, 1, low, high],
    )
}

/// g32v2 with a one-byte count and index: one analog input event at index 0
pub(crate) const fn analog_event(flags: u8, value: i16) -> [u8; 8] {
    let [low, high] = value.to_le_bytes();
    [32, 2, 0x17, 1, 0, flags, low, high]
}

/// g30v2 with a one-byte range: one static analog input at index 0
pub(crate) const fn analog_static(flags: u8, value: i16) -> [u8; 8] {
    let [low, high] = value.to_le_bytes();
    [30, 2, 0x00, 0, 0, flags, low, high]
}

/// A read response fragment with one analog input event
pub(crate) fn read_fragment(seq: Sequence, fir: bool, fin: bool, con: bool) -> Vec<u8> {
    response(
        ControlField::response(seq, fir, fin, con),
        Iin::default(),
        &analog_event(0x01, 7),
    )
}

/// The same response with the CON bit set
pub(crate) fn with_con(mut response: Vec<u8>) -> Vec<u8> {
    let control = ControlField::from(response[0]);
    response[0] = ControlField {
        con: true,
        ..control
    }
    .to_u8();
    response
}

// ---------- unsolicited responses ----------

/// DEVICE_RESTART if `restart_iin`, and no IIN bits otherwise
fn restart(restart_iin: bool) -> Iin {
    if restart_iin {
        Iin::new(Iin1::new(0x80), Iin2::new(0x00))
    } else {
        Iin::default()
    }
}

pub(crate) fn unsol_null(seq: Sequence, restart_iin: bool) -> Vec<u8> {
    unsol_null_custom_iin(seq, restart(restart_iin))
}

pub(crate) fn unsol_null_custom_iin(seq: Sequence, iin: Iin) -> Vec<u8> {
    response(ControlField::unsolicited_response(seq), iin, &[])
}

pub(crate) fn unsol_with_data(seq: Sequence, data: i16, restart_iin: bool) -> Vec<u8> {
    response(
        ControlField::unsolicited_response(seq),
        restart(restart_iin),
        &analog_event(0x00, data),
    )
}
