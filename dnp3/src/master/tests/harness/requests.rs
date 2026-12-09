// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Requests the driver tests expect the master to send, and responses they answer them with,
//! written byte for byte. Sequence numbers are their values: FIR, FIN, CON and UNS take the top
//! four bits of the control octet.

use crate::app::control::{Group12Var1, OpType};
use crate::app::FunctionCode;
use crate::master::{Classes, CommandBuilder, CommandHeaders, ReadRequest};
use dnp3_core::master::CommandSupport;

/// The control octet of a fragment in one piece: FIR and FIN
const FIR_FIN: u8 = 0xC0;
/// CON in a control octet
const CON: u8 = 0x20;
/// UNS in a control octet
const UNS: u8 = 0x10;

/// A request from the master with sequence `seq`, in one fragment, with `function` and `objects`
pub(crate) fn request(seq: u8, function: FunctionCode, objects: &[u8]) -> Vec<u8> {
    let mut request = vec![FIR_FIN | (seq & 0x0F), function.as_u8()];
    request.extend_from_slice(objects);
    request
}

/// A read of class 0
pub(crate) fn class_0() -> ReadRequest {
    ReadRequest::new().add_classes(Classes::class0())
}

/// The request of [`class_0`]: g60v1 for all objects
pub(crate) fn class_0_request(seq: u8) -> Vec<u8> {
    request(seq, FunctionCode::Read, &[60, 1, 0x06])
}

/// The g60 headers of the three event classes, each for all objects
const ALL_EVENT_CLASSES: [u8; 9] = [60, 2, 0x06, 60, 3, 0x06, 60, 4, 0x06];

/// A READ of every class, as the default startup integrity scan sends: g60v2, v3, v4 and then v1
pub(crate) fn integrity_poll_request(seq: u8) -> Vec<u8> {
    let mut objects = ALL_EVENT_CLASSES.to_vec();
    objects.extend([60, 1, 0x06]);
    request(seq, FunctionCode::Read, &objects)
}

/// DISABLE_UNSOLICITED for the three event classes, as the master sends by default
pub(crate) fn disable_unsol_request(seq: u8) -> Vec<u8> {
    request(seq, FunctionCode::DisableUnsolicited, &ALL_EVENT_CLASSES)
}

/// ENABLE_UNSOLICITED for the three event classes, as the master sends by default
pub(crate) fn enable_unsol_request(seq: u8) -> Vec<u8> {
    request(seq, FunctionCode::EnableUnsolicited, &ALL_EVENT_CLASSES)
}

/// DELAY_MEASURE, which has no objects
pub(crate) fn delay_measure(seq: u8) -> Vec<u8> {
    request(seq, FunctionCode::DelayMeasure, &[])
}

/// A CROB that latches output 3 on
pub(crate) fn crob() -> CommandHeaders {
    CommandBuilder::single_header_u16(Group12Var1::from_op_type(OpType::LatchOn), 3)
}

/// The objects of [`crob`]: g12v1 with a two-byte count of one and a two-byte index, LATCH_ON
/// pulsed once for 1000 ms on and 1000 ms off
const LATCH_ON_3: [u8; 18] = [
    12, 1, 0x28, 1, 0, 3, 0, // header, count and index
    0x03, 1, 0xE8, 0x03, 0, 0, 0xE8, 0x03, 0, 0, 0x00, // LATCH_ON, count, on, off, status
];

/// 40 CROBs, whose 527-byte request takes three frames
pub(crate) fn forty_crobs() -> CommandHeaders {
    let mut builder = CommandBuilder::new();
    for index in 0..40 {
        builder.add_u16(Group12Var1::from_op_type(OpType::LatchOn), index);
    }
    builder.build()
}

/// `function` with [`forty_crobs`] and sequence 0: a g12v1 header with a two-byte count of 40,
/// then each CROB with its two-byte index, latching on once for 1000 ms on and 1000 ms off
pub(crate) fn forty_crobs_request(function: FunctionCode) -> Vec<u8> {
    let mut objects = vec![12, 1, 0x28, 40, 0];
    for index in 0..40 {
        objects.extend([index, 0]);
        objects.extend([0x03, 1, 0xE8, 0x03, 0, 0, 0xE8, 0x03, 0, 0, 0x00]);
    }
    request(0, function, &objects)
}

/// `function` with [`crob`]
pub(crate) fn latch_on_3_request(function: FunctionCode, seq: u8) -> Vec<u8> {
    request(seq, function, &LATCH_ON_3)
}

/// The response that echoes [`crob`]
pub(crate) fn command_response(seq: u8) -> Vec<u8> {
    response(FIR_FIN | seq, [0, 0], &LATCH_ON_3)
}

/// The confirm of the unsolicited response with sequence `seq`
pub(crate) fn unsol_confirm(seq: u8) -> Vec<u8> {
    vec![FIR_FIN | UNS | (seq & 0x0F), FunctionCode::Confirm.as_u8()]
}

// ---------- responses ----------

/// A response fragment with this control octet, IIN and objects: an UNSOLICITED_RESPONSE if the
/// control octet has UNS set, and a RESPONSE otherwise
pub(crate) fn response(control: u8, iin: [u8; 2], objects: &[u8]) -> Vec<u8> {
    let function = if control & UNS != 0 {
        FunctionCode::UnsolicitedResponse
    } else {
        FunctionCode::Response
    };
    let mut response = vec![control, function.as_u8(), iin[0], iin[1]];
    response.extend_from_slice(objects);
    response
}

pub(crate) fn empty_response(seq: u8) -> Vec<u8> {
    response(FIR_FIN | (seq & 0x0F), [0, 0], &[])
}

/// A response with sequence `seq` and one analog input event: [`analog_event`] with value 7
pub(crate) fn response_with_data(seq: u8) -> Vec<u8> {
    response(FIR_FIN | (seq & 0x0F), [0, 0], &analog_event(0x00, 7))
}

/// g32v2 with a one-byte count and index: one analog input event at index 0
pub(crate) fn analog_event(flags: u8, value: i16) -> [u8; 8] {
    let [low, high] = value.to_le_bytes();
    [32, 2, 0x17, 1, 0, flags, low, high]
}

/// The same response with the CON bit set
pub(crate) fn with_con(mut response: Vec<u8>) -> Vec<u8> {
    response[0] |= CON;
    response
}

/// An unsolicited response with sequence `seq` and CON, with DEVICE_RESTART if `restart_iin`
pub(crate) fn unsol_null(seq: u8, restart_iin: bool) -> Vec<u8> {
    unsolicited(seq, restart_iin, &[])
}

/// [`unsol_null`] with one analog input event of value `data`
pub(crate) fn unsol_with_data(seq: u8, data: i16, restart_iin: bool) -> Vec<u8> {
    unsolicited(seq, restart_iin, &analog_event(0x00, data))
}

fn unsolicited(seq: u8, restart_iin: bool, objects: &[u8]) -> Vec<u8> {
    let iin1 = if restart_iin { 0x80 } else { 0x00 };
    response(FIR_FIN | CON | UNS | (seq & 0x0F), [iin1, 0], objects)
}

// ---------- files ----------

/// One object of g70 `variation` in free format: a one-byte count of one and its two-byte size
fn free_format(variation: u8, object: &[u8]) -> Vec<u8> {
    let size = u16::try_from(object.len()).unwrap();
    let mut header = vec![70, variation, 0x5B, 1];
    header.extend_from_slice(&size.to_le_bytes());
    header.extend_from_slice(object);
    header
}

/// A response with sequence `seq` carrying a g70v4, file command status, without text
pub(crate) fn file_status_response(
    seq: u8,
    handle: u32,
    file_size: u32,
    max_block_size: u16,
    status: u8,
) -> Vec<u8> {
    let mut object = handle.to_le_bytes().to_vec();
    object.extend_from_slice(&file_size.to_le_bytes());
    object.extend_from_slice(&max_block_size.to_le_bytes());
    object.extend_from_slice(&[0, 0, status]); // request ID and status
    response(FIR_FIN | seq, [0, 0], &free_format(4, &object))
}

/// A response with sequence `seq` carrying a g70v5, file transport, of `block` with `data`
pub(crate) fn file_transport_response(seq: u8, handle: u32, block: u32, data: &[u8]) -> Vec<u8> {
    let mut object = handle.to_le_bytes().to_vec();
    object.extend_from_slice(&block.to_le_bytes());
    object.extend_from_slice(data);
    response(FIR_FIN | seq, [0, 0], &free_format(5, &object))
}

/// OPEN_FILE of "f.txt" to read with blocks of up to 256 bytes and `auth_key`, with the master's
/// request ID, no time of creation, no permissions and no size: one g70v3, whose fixed fields end
/// 26 bytes in, where the name starts
pub(crate) fn open_request(seq: u8, auth_key: u32) -> Vec<u8> {
    let name = b"f.txt";
    let mut object = vec![26, 0, 5, 0]; // name offset and size
    object.extend_from_slice(&[0; 6]); // time of creation
    object.extend_from_slice(&[0; 2]); // permissions
    object.extend_from_slice(&auth_key.to_le_bytes());
    object.extend_from_slice(&[0; 4]); // file size
    object.extend_from_slice(&[1, 0]); // mode: read
    object.extend_from_slice(&256u16.to_le_bytes());
    object.extend_from_slice(b"SF"); // the request ID
    object.extend_from_slice(name);
    request(seq, FunctionCode::OpenFile, &free_format(3, &object))
}

/// A READ of `block` of the file with `handle`: one g70v5 without data
pub(crate) fn read_block_request(seq: u8, handle: u32, block: u32) -> Vec<u8> {
    let mut object = handle.to_le_bytes().to_vec();
    object.extend_from_slice(&block.to_le_bytes());
    request(seq, FunctionCode::Read, &free_format(5, &object))
}

/// CLOSE_FILE of the file with `handle`: a g70v4 with the master's request ID
pub(crate) fn close_request(seq: u8, handle: u32) -> Vec<u8> {
    let mut object = handle.to_le_bytes().to_vec();
    object.extend_from_slice(&[0; 6]); // file size and max block size
    object.extend_from_slice(b"SF"); // the request ID
    object.push(0); // status: success
    request(seq, FunctionCode::CloseFile, &free_format(4, &object))
}

/// AUTHENTICATE_FILE for user "user" and password "pass" with sequence 0
pub(crate) const AUTH_REQUEST: &[u8] = &[
    0xC0, 0x1D, 70, 2, 0x5B, 0x01, 0x14, 0x00, // header, length = 20
    0x0C, 0x00, 0x04, 0x00, // user name offset and size
    0x10, 0x00, 0x04, 0x00, // password offset and size
    0x00, 0x00, 0x00, 0x00, // auth key
    b'u', b's', b'e', b'r', b'p', b'a', b's', b's',
];
