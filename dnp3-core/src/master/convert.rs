// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::time::Duration;

use crate::app::measurement::*;
use crate::app::variations::{Group2Var3, Group4Var3};

impl Time {
    pub(crate) fn checked_add(self, x: u16) -> Option<Self> {
        match self {
            Time::Synchronized(ts) => ts
                .checked_add(Duration::from_millis(x.into()))
                .map(Time::Synchronized),
            Time::Unsynchronized(ts) => ts
                .checked_add(Duration::from_millis(x.into()))
                .map(Time::Unsynchronized),
        }
    }
}

impl Group2Var3 {
    pub(crate) fn to_measurement(self, cto: Option<Time>) -> BinaryInput {
        let flags = Flags::new(self.flags);
        BinaryInput {
            value: flags.state(),
            flags,
            time: cto.and_then(|x| x.checked_add(self.time)),
        }
    }
}

impl Group4Var3 {
    pub(crate) fn to_measurement(self, cto: Option<Time>) -> DoubleBitBinaryInput {
        let flags = Flags::new(self.flags);
        DoubleBitBinaryInput {
            value: flags.double_bit_state(),
            flags,
            time: cto.and_then(|x| x.checked_add(self.time)),
        }
    }
}

impl BinaryInput {
    /// The state of a packed binary input (g1v1), which carries no flags or time: online
    pub(crate) fn packed(value: bool) -> Self {
        Self {
            value,
            flags: Flags::ONLINE,
            time: None,
        }
    }
}

impl BinaryOutputStatus {
    /// The state of a packed binary output status (g10v1), which carries no flags or time: online
    pub(crate) fn packed(value: bool) -> Self {
        Self {
            value,
            flags: Flags::ONLINE,
            time: None,
        }
    }
}

impl DoubleBitBinaryInput {
    /// The state of a packed double-bit binary input (g3v1), which carries no flags or time:
    /// online
    pub(crate) fn packed(value: DoubleBit) -> Self {
        Self {
            value,
            flags: Flags::ONLINE,
            time: None,
        }
    }
}
