// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The link layer replies the frames a run reads call for: each outstation of the channel has
//! the secondary link state of its address, which a frame from a master to it, or to the self
//! address it answers, reaches

use crate::wire::{OutFrame, Secondary, DIR, PRM};

use super::case::STATIONS;

/// The self address
const SELF_ADDRESS: u16 = 0xFFFC;

/// Who last reset each outstation's link
pub(crate) struct Links {
    owners: [Secondary; 2],
    /// the outstation that answers the self address, if one does
    self_station: Option<usize>,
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
            owners: [Secondary::NotReset; 2],
            self_station,
        }
    }

    /// A session begins, which resets every link
    pub(crate) fn reset(&mut self) {
        self.owners = [Secondary::NotReset; 2];
    }

    /// Bytes reached the link layer that may hold any frames
    pub(crate) fn lost(&mut self) {
        self.owners = [Secondary::Unknown; 2];
    }

    /// The link layer read `frame` whole: add the reply it calls for to `owed`
    pub(crate) fn read(&mut self, frame: &OutFrame, owed: &mut Vec<Owed>) {
        let primary = frame.control & (DIR | PRM) == DIR | PRM;
        let Some(station) = self.station(frame.destination) else {
            return;
        };
        if !primary {
            return;
        }
        if let Some(reply) = self.owners[station].read(frame.control, frame.source) {
            owed.push(Owed {
                station,
                to: frame.source,
                function: reply.function,
                certain: reply.certain,
            });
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
