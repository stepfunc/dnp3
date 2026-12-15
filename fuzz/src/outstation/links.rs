// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The link layer replies the frames a run reads call for
//!
//! A RESET_LINK_STATES or a REQUEST_LINK_STATUS without FCV, from a master to an outstation, gets
//! an ACK or a LINK_STATUS. A TEST_LINK_STATES or CONFIRMED_USER_DATA with FCV gets an ACK only
//! from the master that last reset the outstation's link, whatever its FCB, so the harness keeps
//! who that is while it knows every frame read since the session began.

use crate::wire::{OutFrame, DIR, FCV, PRM};

use super::case::STATIONS;

/// The function bits of a frame's control field
const FUNCTION: u8 = 0x0F;
/// The lowest address that isn't an endpoint's: reserved, self and broadcast addresses
const FIRST_RESERVED: u16 = 0xFFF0;
/// The self address
const SELF_ADDRESS: u16 = 0xFFFC;

/// The primary functions that call for a reply
const RESET_LINK_STATES: u8 = 0;
const TEST_LINK_STATES: u8 = 2;
const CONFIRMED_USER_DATA: u8 = 3;
const REQUEST_LINK_STATUS: u8 = 9;

/// The secondary functions of the replies
pub(crate) const ACK: u8 = 0;
pub(crate) const LINK_STATUS: u8 = 11;

/// Who last reset each outstation's link
pub(crate) struct Links {
    owners: [Owner; 2],
    /// the outstation that answers the self address, if one does
    self_station: Option<usize>,
}

#[derive(Copy, Clone)]
enum Owner {
    NotReset,
    Reset(u16),
    /// raw bytes may have reset it
    Unknown,
}

/// A reply a frame the run read calls for
#[derive(Copy, Clone, Debug)]
pub(crate) struct Owed {
    /// the index of the outstation that replies
    pub(crate) station: usize,
    /// the master it replies to
    pub(crate) to: u16,
    /// ACK or LINK_STATUS
    pub(crate) function: u8,
    /// whether the reply is due for certain, rather than allowed
    pub(crate) certain: bool,
}

impl Links {
    pub(crate) fn new(self_station: Option<usize>) -> Self {
        Self {
            owners: [Owner::NotReset; 2],
            self_station,
        }
    }

    /// A session begins, which resets every link
    pub(crate) fn reset(&mut self) {
        self.owners = [Owner::NotReset; 2];
    }

    /// Bytes reached the link layer that may hold any frames
    pub(crate) fn lost(&mut self) {
        self.owners = [Owner::Unknown; 2];
    }

    /// The link layer read `frame` whole: add the reply it calls for to `owed`
    pub(crate) fn read(&mut self, frame: &OutFrame, owed: &mut Vec<Owed>) {
        let primary = frame.control & (DIR | PRM) == DIR | PRM;
        let Some(station) = self.station(frame.destination) else {
            return;
        };
        if !primary || frame.source >= FIRST_RESERVED {
            return;
        }
        let fcv = frame.control & FCV != 0;
        let mut reply = |function: u8, certain: bool| {
            owed.push(Owed {
                station,
                to: frame.source,
                function,
                certain,
            });
        };
        match (frame.control & FUNCTION, fcv) {
            (RESET_LINK_STATES, false) => {
                reply(ACK, true);
                self.owners[station] = Owner::Reset(frame.source);
            }
            (REQUEST_LINK_STATUS, false) => reply(LINK_STATUS, true),
            (TEST_LINK_STATES | CONFIRMED_USER_DATA, true) => match self.owners[station] {
                Owner::Reset(owner) if owner == frame.source => reply(ACK, true),
                Owner::Reset(_) | Owner::NotReset => {}
                Owner::Unknown => reply(ACK, false),
            },
            _ => {}
        }
    }

    /// The outstation a frame to `destination` reaches, if one does and it isn't a broadcast
    fn station(&self, destination: u16) -> Option<usize> {
        if destination == SELF_ADDRESS {
            return self.self_station;
        }
        STATIONS.iter().position(|x| *x == destination)
    }
}
