// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The link layer replies a core's local address owes the primary frames it reads
//!
//! A RESET_LINK_STATES or a REQUEST_LINK_STATUS without FCV gets an ACK or a LINK_STATUS. A
//! TEST_LINK_STATES or CONFIRMED_USER_DATA with FCV gets an ACK only from the endpoint that last
//! reset the local address's link, whatever its FCB, so the harness keeps who that is while it
//! knows every frame read since the session began. Which frames reach a local address, by DIR
//! and by destination, is the caller's to decide.

use super::frame::{
    ACK, CONFIRMED_USER_DATA, FCV, LINK_STATUS, REQUEST_LINK_STATUS, RESET_LINK_STATES,
    TEST_LINK_STATES,
};

/// The function bits of a frame's control field
const FUNCTION: u8 = 0x0F;
/// The lowest address that isn't an endpoint's: reserved, self and broadcast addresses
pub(crate) const FIRST_RESERVED: u16 = 0xFFF0;

/// Who last reset the link of one local address
#[derive(Copy, Clone)]
pub(crate) enum Secondary {
    NotReset,
    Reset(u16),
    /// bytes the harness didn't build may have reset it
    Unknown,
}

/// A reply a primary frame calls for
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reply {
    /// ACK or LINK_STATUS
    pub(crate) function: u8,
    /// whether the reply is due for certain, rather than allowed
    pub(crate) certain: bool,
}

impl Secondary {
    /// The local address read the primary frame with `control` from `source` whole: the reply
    /// it calls for, if any
    pub(crate) fn read(&mut self, control: u8, source: u16) -> Option<Reply> {
        if source >= FIRST_RESERVED {
            return None;
        }
        let reply = |function: u8, certain: bool| Some(Reply { function, certain });
        match (control & FUNCTION, control & FCV != 0) {
            (RESET_LINK_STATES, false) => {
                *self = Self::Reset(source);
                reply(ACK, true)
            }
            (REQUEST_LINK_STATUS, false) => reply(LINK_STATUS, true),
            (TEST_LINK_STATES | CONFIRMED_USER_DATA, true) => match *self {
                Self::Reset(owner) if owner == source => reply(ACK, true),
                Self::Reset(_) | Self::NotReset => None,
                Self::Unknown => reply(ACK, false),
            },
            _ => None,
        }
    }
}
