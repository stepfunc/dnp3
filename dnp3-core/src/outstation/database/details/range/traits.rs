// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::measurement::*;
use crate::app::response::convert::{AnalogConversions, ToVariation};
use crate::app::variations::*;
use crate::outstation::database::config::*;
use crate::outstation::database::details::range::writer::RangeWriter;
use crate::outstation::database::variations::*;
use crate::util::BadWrite;
use crate::util::float::{f64_to_f32, round_to_u16, round_to_u32};

pub(crate) trait StaticVariation<T>: Copy {
    // most of the time this just returns itself
    // but g1v1, g4v1, g10v1 will return a different variation
    // if the flags are not ONLINE
    fn promote(&self, _value: &T) -> Self {
        *self
    }

    /// Write `value` at `index` in the encoding of this variation, failing if it doesn't fit
    fn write(self, writer: &mut RangeWriter, index: u16, value: &T) -> Result<(), BadWrite>;
}

impl StaticVariation<BinaryInput> for StaticBinaryInputVariation {
    fn promote(&self, value: &BinaryInput) -> Self {
        if let StaticBinaryInputVariation::Group1Var1 = self {
            if value.flags.without(Flags::STATE) == Flags::ONLINE {
                *self
            } else {
                StaticBinaryInputVariation::Group1Var2
            }
        } else {
            *self
        }
    }

    fn write(
        self,
        writer: &mut RangeWriter,
        index: u16,
        value: &BinaryInput,
    ) -> Result<(), BadWrite> {
        match self {
            Self::Group1Var1 => writer.write_packed(index, Variation::Group1Var1, value.value),
            Self::Group1Var2 => writer.write_fixed::<Group1Var2, _>(index, value),
        }
    }
}

impl StaticVariation<DoubleBitBinaryInput> for StaticDoubleBitBinaryInputVariation {
    fn promote(&self, value: &DoubleBitBinaryInput) -> Self {
        if let StaticDoubleBitBinaryInputVariation::Group3Var1 = self {
            if value.flags.without(Flags::STATE | Flags::DOUBLE_BIT_LOW) == Flags::ONLINE {
                *self
            } else {
                StaticDoubleBitBinaryInputVariation::Group3Var2
            }
        } else {
            *self
        }
    }

    fn write(
        self,
        writer: &mut RangeWriter,
        index: u16,
        value: &DoubleBitBinaryInput,
    ) -> Result<(), BadWrite> {
        match self {
            Self::Group3Var1 => writer.write_packed(index, Variation::Group3Var1, value.value),
            Self::Group3Var2 => writer.write_fixed::<Group3Var2, _>(index, value),
        }
    }
}

impl StaticVariation<BinaryOutputStatus> for StaticBinaryOutputStatusVariation {
    fn promote(&self, value: &BinaryOutputStatus) -> Self {
        if let StaticBinaryOutputStatusVariation::Group10Var1 = self {
            if value.flags.without(Flags::STATE) == Flags::ONLINE {
                *self
            } else {
                StaticBinaryOutputStatusVariation::Group10Var2
            }
        } else {
            *self
        }
    }

    fn write(
        self,
        writer: &mut RangeWriter,
        index: u16,
        value: &BinaryOutputStatus,
    ) -> Result<(), BadWrite> {
        match self {
            Self::Group10Var1 => writer.write_packed(index, Variation::Group10Var1, value.value),
            Self::Group10Var2 => writer.write_fixed::<Group10Var2, _>(index, value),
        }
    }
}

impl StaticVariation<Counter> for StaticCounterVariation {
    fn promote(&self, value: &Counter) -> Self {
        if value.flags == Flags::ONLINE {
            return *self;
        }

        match self {
            Self::Group20Var5 => Self::Group20Var1,
            Self::Group20Var6 => Self::Group20Var2,
            Self::Group20Var1 | Self::Group20Var2 => *self,
        }
    }

    fn write(self, writer: &mut RangeWriter, index: u16, value: &Counter) -> Result<(), BadWrite> {
        match self {
            Self::Group20Var1 => writer.write_fixed::<Group20Var1, _>(index, value),
            Self::Group20Var2 => writer.write_fixed::<Group20Var2, _>(index, value),
            Self::Group20Var5 => writer.write_fixed::<Group20Var5, _>(index, value),
            Self::Group20Var6 => writer.write_fixed::<Group20Var6, _>(index, value),
        }
    }
}

impl StaticVariation<f64> for AnalogInputDeadBandVariation {
    fn write(self, writer: &mut RangeWriter, index: u16, value: &f64) -> Result<(), BadWrite> {
        match self {
            Self::Group34Var1 => writer.write_fixed::<Group34Var1, _>(index, value),
            Self::Group34Var2 => writer.write_fixed::<Group34Var2, _>(index, value),
            Self::Group34Var3 => writer.write_fixed::<Group34Var3, _>(index, value),
        }
    }
}

impl ToVariation<Group34Var1> for f64 {
    fn to_variation(&self) -> Group34Var1 {
        Group34Var1 {
            value: round_to_u16(*self),
        }
    }
}

impl ToVariation<Group34Var2> for f64 {
    fn to_variation(&self) -> Group34Var2 {
        Group34Var2 {
            value: round_to_u32(*self),
        }
    }
}

impl ToVariation<Group34Var3> for f64 {
    fn to_variation(&self) -> Group34Var3 {
        let num = *self;
        // finite values past the f32 range clamp, and infinity is kept
        let value = if num.is_finite() && num > f32::MAX.into() {
            f32::MAX
        } else if num.is_finite() && num < f32::MIN.into() {
            f32::MIN
        } else {
            f64_to_f32(num)
        };

        Group34Var3 { value }
    }
}

impl StaticVariation<FrozenCounter> for StaticFrozenCounterVariation {
    fn promote(&self, value: &FrozenCounter) -> Self {
        if value.flags == Flags::ONLINE {
            return *self;
        }

        match self {
            Self::Group21Var9 => Self::Group21Var1,
            Self::Group21Var10 => Self::Group21Var2,
            Self::Group21Var1 | Self::Group21Var2 | Self::Group21Var5 | Self::Group21Var6 => *self,
        }
    }

    fn write(
        self,
        writer: &mut RangeWriter,
        index: u16,
        value: &FrozenCounter,
    ) -> Result<(), BadWrite> {
        match self {
            Self::Group21Var1 => writer.write_fixed::<Group21Var1, _>(index, value),
            Self::Group21Var2 => writer.write_fixed::<Group21Var2, _>(index, value),
            Self::Group21Var5 => writer.write_fixed::<Group21Var5, _>(index, value),
            Self::Group21Var6 => writer.write_fixed::<Group21Var6, _>(index, value),
            Self::Group21Var9 => writer.write_fixed::<Group21Var9, _>(index, value),
            Self::Group21Var10 => writer.write_fixed::<Group21Var10, _>(index, value),
        }
    }
}

impl StaticVariation<AnalogInput> for StaticAnalogInputVariation {
    // the flags checked are those the variation with flags would report,
    // which include OVER_RANGE if the value doesn't fit
    fn promote(&self, value: &AnalogInput) -> Self {
        match self {
            Self::Group30Var3 if value.to_i32().0 != Flags::ONLINE => Self::Group30Var1,
            Self::Group30Var4 if value.to_i16().0 != Flags::ONLINE => Self::Group30Var2,
            Self::Group30Var1
            | Self::Group30Var2
            | Self::Group30Var3
            | Self::Group30Var4
            | Self::Group30Var5
            | Self::Group30Var6 => *self,
        }
    }

    fn write(
        self,
        writer: &mut RangeWriter,
        index: u16,
        value: &AnalogInput,
    ) -> Result<(), BadWrite> {
        match self {
            Self::Group30Var1 => writer.write_fixed::<Group30Var1, _>(index, value),
            Self::Group30Var2 => writer.write_fixed::<Group30Var2, _>(index, value),
            Self::Group30Var3 => writer.write_fixed::<Group30Var3, _>(index, value),
            Self::Group30Var4 => writer.write_fixed::<Group30Var4, _>(index, value),
            Self::Group30Var5 => writer.write_fixed::<Group30Var5, _>(index, value),
            Self::Group30Var6 => writer.write_fixed::<Group30Var6, _>(index, value),
        }
    }
}

impl StaticVariation<AnalogOutputStatus> for StaticAnalogOutputStatusVariation {
    fn write(
        self,
        writer: &mut RangeWriter,
        index: u16,
        value: &AnalogOutputStatus,
    ) -> Result<(), BadWrite> {
        match self {
            Self::Group40Var1 => writer.write_fixed::<Group40Var1, _>(index, value),
            Self::Group40Var2 => writer.write_fixed::<Group40Var2, _>(index, value),
            Self::Group40Var3 => writer.write_fixed::<Group40Var3, _>(index, value),
            Self::Group40Var4 => writer.write_fixed::<Group40Var4, _>(index, value),
        }
    }
}

impl StaticVariation<OctetString> for StaticOctetStringVariation {
    fn write(
        self,
        writer: &mut RangeWriter,
        index: u16,
        value: &OctetString,
    ) -> Result<(), BadWrite> {
        writer.write_octets(index, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g34v1(value: f64) -> u16 {
        ToVariation::<Group34Var1>::to_variation(&value).value
    }

    fn g34v2(value: f64) -> u32 {
        ToVariation::<Group34Var2>::to_variation(&value).value
    }

    fn g34v3(value: f64) -> f32 {
        ToVariation::<Group34Var3>::to_variation(&value).value
    }

    #[test]
    fn integer_deadbands_round_and_saturate() {
        assert_eq!(g34v1(0.5), 1);
        assert_eq!(g34v1(-0.4), 0);
        assert_eq!(g34v1(65534.6), u16::MAX);
        assert_eq!(g34v1(65535.5), u16::MAX);
        assert_eq!(g34v1(f64::INFINITY), u16::MAX);
        assert_eq!(g34v1(f64::NEG_INFINITY), 0);
        assert_eq!(g34v1(f64::NAN), 0);

        assert_eq!(g34v2(2.5), 3);
        assert_eq!(g34v2(4_294_967_295.5), u32::MAX);
        assert_eq!(g34v2(f64::INFINITY), u32::MAX);
        assert_eq!(g34v2(f64::NEG_INFINITY), 0);
        assert_eq!(g34v2(f64::NAN), 0);
    }

    #[test]
    fn float_deadband_clamps_to_the_f32_range() {
        // these values are exact, so compare their bits
        assert_eq!(g34v3(1.5).to_bits(), 1.5f32.to_bits());
        assert_eq!(g34v3(f64::MAX).to_bits(), f32::MAX.to_bits());
        assert_eq!(g34v3(f64::MIN).to_bits(), f32::MIN.to_bits());
        assert_eq!(g34v3(f64::INFINITY).to_bits(), f32::INFINITY.to_bits());
        assert!(g34v3(f64::NAN).is_nan());
    }
}
