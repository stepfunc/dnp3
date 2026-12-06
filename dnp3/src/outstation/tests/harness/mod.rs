// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The outstation driver tests' harness, recording application and the requests and responses
//! they send and expect

pub(crate) use application::*;
pub(crate) use link::*;

mod application;
mod link;

/// READ class 0 with sequence 0, and the response to it, with only the restart IIN
pub(crate) const READ_CLASS_0_SEQ_0: &[u8] = &[0xC0, 0x01, 60, 1, 0x06];
pub(crate) const EMPTY_RESPONSE_SEQ_0: &[u8] = &[0xC0, 0x81, 0x80, 0x00];
/// a READ without object headers
pub(crate) const EMPTY_READ: &[u8] = &[0xC0, 0x01];
/// READ class 1, 2 and 3
pub(crate) const READ_CLASS_123: &[u8] = &[0xC0, 0x01, 60, 2, 0x06, 60, 3, 0x06, 60, 4, 0x06];
/// the response with CON to a READ, with the event of binary input 0 and the restart IIN
pub(crate) const BINARY_0_EVENT_RESPONSE_SEQ_0: &[u8] = &[
    0xE0, 0x81, 0x80, 0x00, 0x02, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x81,
];

/// the null unsolicited response with the restart IIN, and its confirm
pub(crate) const NULL_UNSOLICITED_SEQ_0: &[u8] = &[0xF0, 0x82, 0x80, 0x00];
pub(crate) const UNSOLICITED_CONFIRM_SEQ_0: &[u8] = &[0xD0, 0x00];
/// ENABLE_UNSOLICITED for classes 1, 2 and 3
pub(crate) const ENABLE_UNSOLICITED_SEQ_0: &[u8] = &[
    0xC0, 0x14, 0x3C, 0x02, 0x06, 0x3C, 0x03, 0x06, 0x3C, 0x04, 0x06,
];
