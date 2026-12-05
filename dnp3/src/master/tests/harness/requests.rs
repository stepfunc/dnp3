// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The requests the master suites expect the master to send, and the responses they answer them
//! with
//!
//! The requests are written byte for byte, not with the writers the master uses, so a writer that
//! puts a header in the wrong place or order fails the suites as well as its own unit tests.

use scursor::WriteCursor;

use crate::app::format::free_format::FreeFormat;
use crate::app::format::write::HeaderWriter;
use crate::app::{ControlField, FunctionCode, Iin, Iin1, Iin2, Sequence};
use crate::master::{Classes, EventClasses, ReadRequest};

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

/// A READ of every class, as the default startup integrity scan sends
pub(crate) fn integrity_poll_request(seq: Sequence) -> Vec<u8> {
    class_scan_request(Classes::all(), seq)
}

/// `function`, ENABLE_UNSOLICITED or DISABLE_UNSOLICITED, for the event classes `events`
pub(crate) fn unsolicited_request(
    function: FunctionCode,
    events: EventClasses,
    seq: Sequence,
) -> Vec<u8> {
    request(seq, function, &class_headers(Classes::new(false, events)))
}

/// DISABLE_UNSOLICITED for the three event classes
pub(crate) fn disable_unsol_request(seq: Sequence) -> Vec<u8> {
    unsolicited_request(FunctionCode::DisableUnsolicited, EventClasses::all(), seq)
}

/// ENABLE_UNSOLICITED for the three event classes
pub(crate) fn enable_unsol_request(seq: Sequence) -> Vec<u8> {
    unsolicited_request(FunctionCode::EnableUnsolicited, EventClasses::all(), seq)
}

/// A WRITE of IIN1.7 = 0, which clears the restart IIN: g80v1 with a 1-byte start-stop of 7 to 7
pub(crate) fn clear_restart_iin(seq: Sequence) -> Vec<u8> {
    request(seq, FunctionCode::Write, &[80, 1, 0x00, 7, 7, 0x00])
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
    let mut buffer = [0; 64];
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
