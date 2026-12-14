// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::outstation::database::EventClass;
use crate::outstation::PointType;

/// An event removed from the buffer because it can't fit an empty fragment of the response being
/// written
#[derive(Copy, Clone, Debug)]
pub(crate) struct UnsendableEvent {
    pub(crate) id: u64,
    pub(crate) index: u16,
    pub(crate) class: EventClass,
    pub(crate) point_type: PointType,
    /// the length of an octet string
    pub(crate) octets: Option<usize>,
    /// the bytes an empty fragment of the response has for objects
    pub(crate) available: usize,
}

pub(crate) fn log_unsendable(event: UnsendableEvent) {
    let UnsendableEvent {
        id,
        index,
        class,
        point_type,
        octets,
        available,
    } = event;
    match octets {
        Some(len) => warn!(
            "dropped event {id} ({point_type:?} {index}, {class:?}, {len} bytes): it can't fit the {available} bytes an empty response fragment has for objects"
        ),
        None => warn!(
            "dropped event {id} ({point_type:?} {index}, {class:?}): it can't fit the {available} bytes an empty response fragment has for objects"
        ),
    }
}
