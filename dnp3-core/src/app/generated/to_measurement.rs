// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//  _   _         ______    _ _ _   _             _ _ _
// | \ | |       |  ____|  | (_) | (_)           | | | |
// |  \| | ___   | |__   __| |_| |_ _ _ __   __ _| | | |
// | . ` |/ _ \  |  __| / _` | | __| | '_ \ / _` | | | |
// | |\  | (_) | | |___| (_| | | |_| | | | | (_| |_|_|_|
// |_| \_|\___/  |______\__,_|_|\__|_|_| |_|\__, (_|_|_)
//                                           __/ |
//                                          |___/
//
// This file is auto-generated. Do not edit manually
//

use crate::app::generated::prefixed::PrefixedVariation;
use crate::app::measurement::*;
use crate::app::parse::traits::Index;
use crate::app::variations::*;

impl From<Group2Var2> for BinaryInput {
    fn from(v: Group2Var2) -> Self {
        let flags = Flags::new(v.flags);
        BinaryInput {
            value : flags.state(),
            flags,
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group2Var1> for BinaryInput {
    fn from(v: Group2Var1) -> Self {
        let flags = Flags::new(v.flags);
        BinaryInput {
            value : flags.state(),
            flags,
            time : None,
        }
    }
}

impl From<Group1Var2> for BinaryInput {
    fn from(v: Group1Var2) -> Self {
        let flags = Flags::new(v.flags);
        BinaryInput {
            value : flags.state(),
            flags,
            time : None,
        }
    }
}


impl From<Group11Var2> for BinaryOutputStatus {
    fn from(v: Group11Var2) -> Self {
        let flags = Flags::new(v.flags);
        BinaryOutputStatus {
            value : flags.state(),
            flags,
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group11Var1> for BinaryOutputStatus {
    fn from(v: Group11Var1) -> Self {
        let flags = Flags::new(v.flags);
        BinaryOutputStatus {
            value : flags.state(),
            flags,
            time : None,
        }
    }
}

impl From<Group10Var2> for BinaryOutputStatus {
    fn from(v: Group10Var2) -> Self {
        let flags = Flags::new(v.flags);
        BinaryOutputStatus {
            value : flags.state(),
            flags,
            time : None,
        }
    }
}


impl From<Group4Var2> for DoubleBitBinaryInput {
    fn from(v: Group4Var2) -> Self {
        let flags = Flags::new(v.flags);
        DoubleBitBinaryInput {
            value : flags.double_bit_state(),
            flags,
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group4Var1> for DoubleBitBinaryInput {
    fn from(v: Group4Var1) -> Self {
        let flags = Flags::new(v.flags);
        DoubleBitBinaryInput {
            value : flags.double_bit_state(),
            flags,
            time : None,
        }
    }
}

impl From<Group3Var2> for DoubleBitBinaryInput {
    fn from(v: Group3Var2) -> Self {
        let flags = Flags::new(v.flags);
        DoubleBitBinaryInput {
            value : flags.double_bit_state(),
            flags,
            time : None,
        }
    }
}


impl From<Group22Var6> for Counter {
    fn from(v: Group22Var6) -> Self {
        Counter {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group22Var5> for Counter {
    fn from(v: Group22Var5) -> Self {
        Counter {
            value : v.value,
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group22Var2> for Counter {
    fn from(v: Group22Var2) -> Self {
        Counter {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group22Var1> for Counter {
    fn from(v: Group22Var1) -> Self {
        Counter {
            value : v.value,
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group20Var6> for Counter {
    fn from(v: Group20Var6) -> Self {
        Counter {
            value : v.value.into(),
            flags: Flags::ONLINE,
            time : None,
        }
    }
}

impl From<Group20Var5> for Counter {
    fn from(v: Group20Var5) -> Self {
        Counter {
            value : v.value,
            flags: Flags::ONLINE,
            time : None,
        }
    }
}

impl From<Group20Var2> for Counter {
    fn from(v: Group20Var2) -> Self {
        Counter {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group20Var1> for Counter {
    fn from(v: Group20Var1) -> Self {
        Counter {
            value : v.value,
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}


impl From<Group23Var6> for FrozenCounter {
    fn from(v: Group23Var6) -> Self {
        FrozenCounter {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group23Var5> for FrozenCounter {
    fn from(v: Group23Var5) -> Self {
        FrozenCounter {
            value : v.value,
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group23Var2> for FrozenCounter {
    fn from(v: Group23Var2) -> Self {
        FrozenCounter {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group23Var1> for FrozenCounter {
    fn from(v: Group23Var1) -> Self {
        FrozenCounter {
            value : v.value,
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group21Var10> for FrozenCounter {
    fn from(v: Group21Var10) -> Self {
        FrozenCounter {
            value : v.value.into(),
            flags: Flags::ONLINE,
            time : None,
        }
    }
}

impl From<Group21Var9> for FrozenCounter {
    fn from(v: Group21Var9) -> Self {
        FrozenCounter {
            value : v.value,
            flags: Flags::ONLINE,
            time : None,
        }
    }
}

impl From<Group21Var6> for FrozenCounter {
    fn from(v: Group21Var6) -> Self {
        FrozenCounter {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group21Var5> for FrozenCounter {
    fn from(v: Group21Var5) -> Self {
        FrozenCounter {
            value : v.value,
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group21Var2> for FrozenCounter {
    fn from(v: Group21Var2) -> Self {
        FrozenCounter {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group21Var1> for FrozenCounter {
    fn from(v: Group21Var1) -> Self {
        FrozenCounter {
            value : v.value,
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}


impl From<Group32Var8> for AnalogInput {
    fn from(v: Group32Var8) -> Self {
        AnalogInput {
            value : v.value,
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group32Var7> for AnalogInput {
    fn from(v: Group32Var7) -> Self {
        AnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group32Var6> for AnalogInput {
    fn from(v: Group32Var6) -> Self {
        AnalogInput {
            value : v.value,
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group32Var5> for AnalogInput {
    fn from(v: Group32Var5) -> Self {
        AnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group32Var4> for AnalogInput {
    fn from(v: Group32Var4) -> Self {
        AnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group32Var3> for AnalogInput {
    fn from(v: Group32Var3) -> Self {
        AnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group32Var2> for AnalogInput {
    fn from(v: Group32Var2) -> Self {
        AnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group32Var1> for AnalogInput {
    fn from(v: Group32Var1) -> Self {
        AnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group30Var6> for AnalogInput {
    fn from(v: Group30Var6) -> Self {
        AnalogInput {
            value : v.value,
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group30Var5> for AnalogInput {
    fn from(v: Group30Var5) -> Self {
        AnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group30Var4> for AnalogInput {
    fn from(v: Group30Var4) -> Self {
        AnalogInput {
            value : v.value.into(),
            flags: Flags::ONLINE,
            time : None,
        }
    }
}

impl From<Group30Var3> for AnalogInput {
    fn from(v: Group30Var3) -> Self {
        AnalogInput {
            value : v.value.into(),
            flags: Flags::ONLINE,
            time : None,
        }
    }
}

impl From<Group30Var2> for AnalogInput {
    fn from(v: Group30Var2) -> Self {
        AnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group30Var1> for AnalogInput {
    fn from(v: Group30Var1) -> Self {
        AnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}


impl From<Group42Var8> for AnalogOutputStatus {
    fn from(v: Group42Var8) -> Self {
        AnalogOutputStatus {
            value : v.value,
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group42Var7> for AnalogOutputStatus {
    fn from(v: Group42Var7) -> Self {
        AnalogOutputStatus {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group42Var6> for AnalogOutputStatus {
    fn from(v: Group42Var6) -> Self {
        AnalogOutputStatus {
            value : v.value,
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group42Var5> for AnalogOutputStatus {
    fn from(v: Group42Var5) -> Self {
        AnalogOutputStatus {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group42Var4> for AnalogOutputStatus {
    fn from(v: Group42Var4) -> Self {
        AnalogOutputStatus {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group42Var3> for AnalogOutputStatus {
    fn from(v: Group42Var3) -> Self {
        AnalogOutputStatus {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group42Var2> for AnalogOutputStatus {
    fn from(v: Group42Var2) -> Self {
        AnalogOutputStatus {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group42Var1> for AnalogOutputStatus {
    fn from(v: Group42Var1) -> Self {
        AnalogOutputStatus {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group40Var4> for AnalogOutputStatus {
    fn from(v: Group40Var4) -> Self {
        AnalogOutputStatus {
            value : v.value,
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group40Var3> for AnalogOutputStatus {
    fn from(v: Group40Var3) -> Self {
        AnalogOutputStatus {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group40Var2> for AnalogOutputStatus {
    fn from(v: Group40Var2) -> Self {
        AnalogOutputStatus {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group40Var1> for AnalogOutputStatus {
    fn from(v: Group40Var1) -> Self {
        AnalogOutputStatus {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}


impl From<Group33Var8> for FrozenAnalogInput {
    fn from(v: Group33Var8) -> Self {
        FrozenAnalogInput {
            value : v.value,
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group33Var7> for FrozenAnalogInput {
    fn from(v: Group33Var7) -> Self {
        FrozenAnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group33Var6> for FrozenAnalogInput {
    fn from(v: Group33Var6) -> Self {
        FrozenAnalogInput {
            value : v.value,
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group33Var5> for FrozenAnalogInput {
    fn from(v: Group33Var5) -> Self {
        FrozenAnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group33Var4> for FrozenAnalogInput {
    fn from(v: Group33Var4) -> Self {
        FrozenAnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group33Var3> for FrozenAnalogInput {
    fn from(v: Group33Var3) -> Self {
        FrozenAnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group33Var2> for FrozenAnalogInput {
    fn from(v: Group33Var2) -> Self {
        FrozenAnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group33Var1> for FrozenAnalogInput {
    fn from(v: Group33Var1) -> Self {
        FrozenAnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group31Var8> for FrozenAnalogInput {
    fn from(v: Group31Var8) -> Self {
        FrozenAnalogInput {
            value : v.value,
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group31Var7> for FrozenAnalogInput {
    fn from(v: Group31Var7) -> Self {
        FrozenAnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group31Var6> for FrozenAnalogInput {
    fn from(v: Group31Var6) -> Self {
        FrozenAnalogInput {
            value : v.value.into(),
            flags: Flags::ONLINE,
            time : None,
        }
    }
}

impl From<Group31Var5> for FrozenAnalogInput {
    fn from(v: Group31Var5) -> Self {
        FrozenAnalogInput {
            value : v.value.into(),
            flags: Flags::ONLINE,
            time : None,
        }
    }
}

impl From<Group31Var4> for FrozenAnalogInput {
    fn from(v: Group31Var4) -> Self {
        FrozenAnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group31Var3> for FrozenAnalogInput {
    fn from(v: Group31Var3) -> Self {
        FrozenAnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : Some(Time::Synchronized(v.time)),
        }
    }
}

impl From<Group31Var2> for FrozenAnalogInput {
    fn from(v: Group31Var2) -> Self {
        FrozenAnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}

impl From<Group31Var1> for FrozenAnalogInput {
    fn from(v: Group31Var1) -> Self {
        FrozenAnalogInput {
            value : v.value.into(),
            flags: Flags::new(v.flags),
            time : None,
        }
    }
}


impl<I: Index> PrefixedVariation<'_, I> {
    /// True if objects of this variation have a time relative to a common time of occurrence
    pub(crate) fn has_relative_time(&self) -> bool {
        matches!(self, PrefixedVariation::Group2Var3(_) | PrefixedVariation::Group4Var3(_))
    }
}
