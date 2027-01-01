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

use crate::app::measurement::*;
use crate::app::response::convert::*;
use crate::app::variations::*;

impl ToVariation<Group2Var2> for BinaryInput {
    fn to_variation(&self) -> Group2Var2 {
        Group2Var2 {
            flags: self.get_wire_flags(),
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group2Var1> for BinaryInput {
    fn to_variation(&self) -> Group2Var1 {
        Group2Var1 {
            flags: self.get_wire_flags(),
        }
    }
}

impl ToVariation<Group1Var2> for BinaryInput {
    fn to_variation(&self) -> Group1Var2 {
        Group1Var2 {
            flags: self.get_wire_flags(),
        }
    }
}


impl ToVariation<Group11Var2> for BinaryOutputStatus {
    fn to_variation(&self) -> Group11Var2 {
        Group11Var2 {
            flags: self.get_wire_flags(),
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group11Var1> for BinaryOutputStatus {
    fn to_variation(&self) -> Group11Var1 {
        Group11Var1 {
            flags: self.get_wire_flags(),
        }
    }
}

impl ToVariation<Group10Var2> for BinaryOutputStatus {
    fn to_variation(&self) -> Group10Var2 {
        Group10Var2 {
            flags: self.get_wire_flags(),
        }
    }
}


impl ToVariation<Group4Var2> for DoubleBitBinaryInput {
    fn to_variation(&self) -> Group4Var2 {
        Group4Var2 {
            flags: self.get_wire_flags(),
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group4Var1> for DoubleBitBinaryInput {
    fn to_variation(&self) -> Group4Var1 {
        Group4Var1 {
            flags: self.get_wire_flags(),
        }
    }
}

impl ToVariation<Group3Var2> for DoubleBitBinaryInput {
    fn to_variation(&self) -> Group3Var2 {
        Group3Var2 {
            flags: self.get_wire_flags(),
        }
    }
}


impl ToVariation<Group22Var6> for Counter {
    fn to_variation(&self) -> Group22Var6 {
        Group22Var6 {
            flags: self.flags.value,
            value: low_16_bits(self.value),
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group22Var5> for Counter {
    fn to_variation(&self) -> Group22Var5 {
        Group22Var5 {
            flags: self.flags.value,
            value: self.value,
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group22Var2> for Counter {
    fn to_variation(&self) -> Group22Var2 {
        Group22Var2 {
            flags: self.flags.value,
            value: low_16_bits(self.value),
        }
    }
}

impl ToVariation<Group22Var1> for Counter {
    fn to_variation(&self) -> Group22Var1 {
        Group22Var1 {
            flags: self.flags.value,
            value: self.value,
        }
    }
}

impl ToVariation<Group20Var6> for Counter {
    fn to_variation(&self) -> Group20Var6 {
        Group20Var6 {
            value: low_16_bits(self.value),
        }
    }
}

impl ToVariation<Group20Var5> for Counter {
    fn to_variation(&self) -> Group20Var5 {
        Group20Var5 {
            value: self.value,
        }
    }
}

impl ToVariation<Group20Var2> for Counter {
    fn to_variation(&self) -> Group20Var2 {
        Group20Var2 {
            flags: self.flags.value,
            value: low_16_bits(self.value),
        }
    }
}

impl ToVariation<Group20Var1> for Counter {
    fn to_variation(&self) -> Group20Var1 {
        Group20Var1 {
            flags: self.flags.value,
            value: self.value,
        }
    }
}


impl ToVariation<Group23Var6> for FrozenCounter {
    fn to_variation(&self) -> Group23Var6 {
        Group23Var6 {
            flags: self.flags.value,
            value: low_16_bits(self.value),
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group23Var5> for FrozenCounter {
    fn to_variation(&self) -> Group23Var5 {
        Group23Var5 {
            flags: self.flags.value,
            value: self.value,
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group23Var2> for FrozenCounter {
    fn to_variation(&self) -> Group23Var2 {
        Group23Var2 {
            flags: self.flags.value,
            value: low_16_bits(self.value),
        }
    }
}

impl ToVariation<Group23Var1> for FrozenCounter {
    fn to_variation(&self) -> Group23Var1 {
        Group23Var1 {
            flags: self.flags.value,
            value: self.value,
        }
    }
}

impl ToVariation<Group21Var10> for FrozenCounter {
    fn to_variation(&self) -> Group21Var10 {
        Group21Var10 {
            value: low_16_bits(self.value),
        }
    }
}

impl ToVariation<Group21Var9> for FrozenCounter {
    fn to_variation(&self) -> Group21Var9 {
        Group21Var9 {
            value: self.value,
        }
    }
}

impl ToVariation<Group21Var6> for FrozenCounter {
    fn to_variation(&self) -> Group21Var6 {
        Group21Var6 {
            flags: self.flags.value,
            value: low_16_bits(self.value),
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group21Var5> for FrozenCounter {
    fn to_variation(&self) -> Group21Var5 {
        Group21Var5 {
            flags: self.flags.value,
            value: self.value,
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group21Var2> for FrozenCounter {
    fn to_variation(&self) -> Group21Var2 {
        Group21Var2 {
            flags: self.flags.value,
            value: low_16_bits(self.value),
        }
    }
}

impl ToVariation<Group21Var1> for FrozenCounter {
    fn to_variation(&self) -> Group21Var1 {
        Group21Var1 {
            flags: self.flags.value,
            value: self.value,
        }
    }
}


impl ToVariation<Group32Var8> for AnalogInput {
    fn to_variation(&self) -> Group32Var8 {
        Group32Var8 {
            flags: self.flags.value,
            value: self.value,
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group32Var7> for AnalogInput {
    fn to_variation(&self) -> Group32Var7 {
        let (_wire_flags, _wire_value) = self.to_f32();
        Group32Var7 {
            flags: _wire_flags.value,
            value: _wire_value,
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group32Var6> for AnalogInput {
    fn to_variation(&self) -> Group32Var6 {
        Group32Var6 {
            flags: self.flags.value,
            value: self.value,
        }
    }
}

impl ToVariation<Group32Var5> for AnalogInput {
    fn to_variation(&self) -> Group32Var5 {
        let (_wire_flags, _wire_value) = self.to_f32();
        Group32Var5 {
            flags: _wire_flags.value,
            value: _wire_value,
        }
    }
}

impl ToVariation<Group32Var4> for AnalogInput {
    fn to_variation(&self) -> Group32Var4 {
        let (_wire_flags, _wire_value) = self.to_i16();
        Group32Var4 {
            flags: _wire_flags.value,
            value: _wire_value,
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group32Var3> for AnalogInput {
    fn to_variation(&self) -> Group32Var3 {
        let (_wire_flags, _wire_value) = self.to_i32();
        Group32Var3 {
            flags: _wire_flags.value,
            value: _wire_value,
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group32Var2> for AnalogInput {
    fn to_variation(&self) -> Group32Var2 {
        let (_wire_flags, _wire_value) = self.to_i16();
        Group32Var2 {
            flags: _wire_flags.value,
            value: _wire_value,
        }
    }
}

impl ToVariation<Group32Var1> for AnalogInput {
    fn to_variation(&self) -> Group32Var1 {
        let (_wire_flags, _wire_value) = self.to_i32();
        Group32Var1 {
            flags: _wire_flags.value,
            value: _wire_value,
        }
    }
}

impl ToVariation<Group30Var6> for AnalogInput {
    fn to_variation(&self) -> Group30Var6 {
        Group30Var6 {
            flags: self.flags.value,
            value: self.value,
        }
    }
}

impl ToVariation<Group30Var5> for AnalogInput {
    fn to_variation(&self) -> Group30Var5 {
        let (_wire_flags, _wire_value) = self.to_f32();
        Group30Var5 {
            flags: _wire_flags.value,
            value: _wire_value,
        }
    }
}

impl ToVariation<Group30Var4> for AnalogInput {
    fn to_variation(&self) -> Group30Var4 {
        let (_wire_flags, _wire_value) = self.to_i16();
        Group30Var4 {
            value: _wire_value,
        }
    }
}

impl ToVariation<Group30Var3> for AnalogInput {
    fn to_variation(&self) -> Group30Var3 {
        let (_wire_flags, _wire_value) = self.to_i32();
        Group30Var3 {
            value: _wire_value,
        }
    }
}

impl ToVariation<Group30Var2> for AnalogInput {
    fn to_variation(&self) -> Group30Var2 {
        let (_wire_flags, _wire_value) = self.to_i16();
        Group30Var2 {
            flags: _wire_flags.value,
            value: _wire_value,
        }
    }
}

impl ToVariation<Group30Var1> for AnalogInput {
    fn to_variation(&self) -> Group30Var1 {
        let (_wire_flags, _wire_value) = self.to_i32();
        Group30Var1 {
            flags: _wire_flags.value,
            value: _wire_value,
        }
    }
}


impl ToVariation<Group42Var8> for AnalogOutputStatus {
    fn to_variation(&self) -> Group42Var8 {
        Group42Var8 {
            flags: self.flags.value,
            value: self.value,
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group42Var7> for AnalogOutputStatus {
    fn to_variation(&self) -> Group42Var7 {
        let (_wire_flags, _wire_value) = self.to_f32();
        Group42Var7 {
            flags: _wire_flags.value,
            value: _wire_value,
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group42Var6> for AnalogOutputStatus {
    fn to_variation(&self) -> Group42Var6 {
        Group42Var6 {
            flags: self.flags.value,
            value: self.value,
        }
    }
}

impl ToVariation<Group42Var5> for AnalogOutputStatus {
    fn to_variation(&self) -> Group42Var5 {
        let (_wire_flags, _wire_value) = self.to_f32();
        Group42Var5 {
            flags: _wire_flags.value,
            value: _wire_value,
        }
    }
}

impl ToVariation<Group42Var4> for AnalogOutputStatus {
    fn to_variation(&self) -> Group42Var4 {
        let (_wire_flags, _wire_value) = self.to_i16();
        Group42Var4 {
            flags: _wire_flags.value,
            value: _wire_value,
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group42Var3> for AnalogOutputStatus {
    fn to_variation(&self) -> Group42Var3 {
        let (_wire_flags, _wire_value) = self.to_i32();
        Group42Var3 {
            flags: _wire_flags.value,
            value: _wire_value,
            time: Time::or_epoch(self.time).timestamp(),
        }
    }
}

impl ToVariation<Group42Var2> for AnalogOutputStatus {
    fn to_variation(&self) -> Group42Var2 {
        let (_wire_flags, _wire_value) = self.to_i16();
        Group42Var2 {
            flags: _wire_flags.value,
            value: _wire_value,
        }
    }
}

impl ToVariation<Group42Var1> for AnalogOutputStatus {
    fn to_variation(&self) -> Group42Var1 {
        let (_wire_flags, _wire_value) = self.to_i32();
        Group42Var1 {
            flags: _wire_flags.value,
            value: _wire_value,
        }
    }
}

impl ToVariation<Group40Var4> for AnalogOutputStatus {
    fn to_variation(&self) -> Group40Var4 {
        Group40Var4 {
            flags: self.flags.value,
            value: self.value,
        }
    }
}

impl ToVariation<Group40Var3> for AnalogOutputStatus {
    fn to_variation(&self) -> Group40Var3 {
        let (_wire_flags, _wire_value) = self.to_f32();
        Group40Var3 {
            flags: _wire_flags.value,
            value: _wire_value,
        }
    }
}

impl ToVariation<Group40Var2> for AnalogOutputStatus {
    fn to_variation(&self) -> Group40Var2 {
        let (_wire_flags, _wire_value) = self.to_i16();
        Group40Var2 {
            flags: _wire_flags.value,
            value: _wire_value,
        }
    }
}

impl ToVariation<Group40Var1> for AnalogOutputStatus {
    fn to_variation(&self) -> Group40Var1 {
        let (_wire_flags, _wire_value) = self.to_i32();
        Group40Var1 {
            flags: _wire_flags.value,
            value: _wire_value,
        }
    }
}

