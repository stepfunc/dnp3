// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! How an outstation converts measurements to the objects it sends

use crate::app::Timestamp;
use crate::app::measurement::*;
use crate::util::float::{f64_to_f32, f64_to_i16, f64_to_i32};

pub(crate) trait ToVariation<V> {
    fn to_variation(&self) -> V;
}

pub(crate) trait WireFlags {
    fn get_wire_flags(&self) -> u8;
}

impl WireFlags for BinaryInput {
    fn get_wire_flags(&self) -> u8 {
        self.flags.with_bits_set_to(Flags::STATE, self.value).value
    }
}

impl WireFlags for DoubleBitBinaryInput {
    fn get_wire_flags(&self) -> u8 {
        let pair = self.value.to_bit_pair();
        self.flags
            .with_bits_set_to(Flags::STATE, pair.high)
            .with_bits_set_to(Flags::DOUBLE_BIT_LOW, pair.low)
            .value
    }
}

impl WireFlags for BinaryOutputStatus {
    fn get_wire_flags(&self) -> u8 {
        self.flags.with_bits_set_to(Flags::STATE, self.value).value
    }
}

impl WireFlags for Counter {
    fn get_wire_flags(&self) -> u8 {
        self.flags.value
    }
}

impl WireFlags for FrozenCounter {
    fn get_wire_flags(&self) -> u8 {
        self.flags.value
    }
}

impl WireFlags for AnalogInput {
    fn get_wire_flags(&self) -> u8 {
        self.flags.value
    }
}

impl WireFlags for AnalogOutputStatus {
    fn get_wire_flags(&self) -> u8 {
        self.flags.value
    }
}

impl Flags {
    /// These flags with the bits of `mask` set to `value`
    pub(crate) fn with_bits_set_to(self, mask: Flags, value: bool) -> Flags {
        if value {
            self | mask
        } else {
            self.without(mask)
        }
    }

    /// These flags with the bits of `mask` cleared
    pub(crate) fn without(self, mask: Flags) -> Flags {
        Flags::new(self.value & !mask.value)
    }
}

impl Time {
    /// `time`, or the unsynchronized epoch when there's none, which a variation that always carries
    /// a time encodes
    pub(crate) fn or_epoch(time: Option<Time>) -> Time {
        time.unwrap_or_else(|| Time::Unsynchronized(Timestamp::new(0)))
    }
}

pub(crate) struct BitPair {
    pub(crate) high: bool,
    pub(crate) low: bool,
}

impl BitPair {
    pub(crate) fn new(high: bool, low: bool) -> Self {
        Self { high, low }
    }
}

impl DoubleBit {
    pub(crate) fn to_bit_pair(self) -> BitPair {
        match self {
            DoubleBit::Intermediate => BitPair::new(false, false),
            DoubleBit::DeterminedOff => BitPair::new(false, true),
            DoubleBit::DeterminedOn => BitPair::new(true, false),
            DoubleBit::Indeterminate => BitPair::new(true, true),
        }
    }

    pub(crate) fn to_byte(self) -> u8 {
        match self {
            DoubleBit::Intermediate => 0b00,
            DoubleBit::DeterminedOff => 0b01,
            DoubleBit::DeterminedOn => 0b10,
            DoubleBit::Indeterminate => 0b11,
        }
    }
}

/// The low 16 bits of a counter, which is how a 32-bit counter rolls over in a 16-bit variation
pub(crate) fn low_16_bits(value: u32) -> u16 {
    let [low, high, _, _] = value.to_le_bytes();
    u16::from_le_bytes([low, high])
}

pub(crate) trait AnalogConversions {
    fn get_value(&self) -> f64;
    fn get_flags(&self) -> Flags;

    /// the flags with OVER_RANGE set, for a value the variation can't represent
    fn over_range<N>(&self, value: N) -> (Flags, N) {
        (self.get_flags() | Flags::OVER_RANGE, value)
    }

    /// NaN is 0 and out of range values clamp, both with OVER_RANGE
    fn to_i16(&self) -> (Flags, i16) {
        let value = self.get_value();

        if value.is_nan() {
            return self.over_range(0);
        }

        if value < i16::MIN.into() {
            return self.over_range(i16::MIN);
        }

        if value > i16::MAX.into() {
            return self.over_range(i16::MAX);
        }

        (self.get_flags(), f64_to_i16(value))
    }

    /// NaN is 0 and out of range values clamp, both with OVER_RANGE
    fn to_i32(&self) -> (Flags, i32) {
        let value = self.get_value();

        if value.is_nan() {
            return self.over_range(0);
        }

        if value < i32::MIN.into() {
            return self.over_range(i32::MIN);
        }

        if value > i32::MAX.into() {
            return self.over_range(i32::MAX);
        }

        (self.get_flags(), f64_to_i32(value))
    }

    /// NaN and infinity are kept, and finite values past the f32 range clamp with OVER_RANGE
    fn to_f32(&self) -> (Flags, f32) {
        let value = self.get_value();

        if value.is_finite() {
            if value < f32::MIN.into() {
                return self.over_range(f32::MIN);
            }

            if value > f32::MAX.into() {
                return self.over_range(f32::MAX);
            }
        }

        (self.get_flags(), f64_to_f32(value))
    }
}

impl AnalogConversions for AnalogInput {
    fn get_value(&self) -> f64 {
        self.value
    }

    fn get_flags(&self) -> Flags {
        self.flags
    }
}

impl AnalogConversions for AnalogOutputStatus {
    fn get_value(&self) -> f64 {
        self.value
    }

    fn get_flags(&self) -> Flags {
        self.flags
    }
}

/// Edge values for the analog conversions, and a model of the integer conversions that never
/// converts a float with `as`, shared by the conversion properties here and master extraction's
#[cfg(test)]
pub(crate) mod analog_model {
    use proptest::prelude::*;

    /// zero and the bounds of i16, i32 and f32
    fn limits() -> Vec<f64> {
        vec![
            0.0,
            i16::MIN.into(),
            i16::MAX.into(),
            i32::MIN.into(),
            i32::MAX.into(),
            f32::MIN.into(),
            f32::MAX.into(),
        ]
    }

    /// half an f32 step past `f32::MAX`, where rounding to f32 gives infinity
    fn past_f32_max() -> f64 {
        f64::from(f32::MAX) + 2f64.powi(103)
    }

    /// each limit, one less and one more, and the adjacent `f64` values
    fn neighbors() -> Vec<f64> {
        limits()
            .into_iter()
            .flat_map(|limit| {
                [
                    limit.next_down(),
                    limit - 1.0,
                    limit,
                    limit + 1.0,
                    limit.next_up(),
                ]
            })
            .collect()
    }

    /// the values on both sides of rounding past the f32 range, the infinities, NaN of both
    /// signs, negative zero and the smallest subnormals
    fn specials() -> Vec<f64> {
        vec![
            past_f32_max(),
            past_f32_max().next_down(),
            -past_f32_max(),
            -past_f32_max().next_down(),
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            -f64::NAN,
            -0.0,
            f64::from_bits(1),
            -f64::from_bits(1),
        ]
    }

    /// fractions, values just past the integer limits, and values far past each range
    fn fixed() -> Vec<f64> {
        vec![
            -1.9,
            0.5,
            -0.5,
            -40000.0,
            40000.0,
            -32768.5,
            32767.5,
            -2147483648.5,
            2147483647.5,
            -1e12,
            1e12,
            f64::MIN,
            f64::MAX,
        ]
    }

    /// the limits and their neighbors, the special values and the fixed edges
    pub(crate) fn edges() -> Vec<f64> {
        neighbors()
            .into_iter()
            .chain(specials())
            .chain(fixed())
            .collect()
    }

    /// every bit pattern, the edges, values near the limits, and the midpoints between adjacent
    /// f32 values, where rounding has to break a tie
    pub(crate) fn value() -> impl Strategy<Value = f64> {
        prop_oneof![
            any::<u64>().prop_map(f64::from_bits),
            -1e10f64..1e10,
            (prop::sample::select(limits()), -2.0f64..2.0)
                .prop_map(|(limit, offset)| limit + offset),
            prop::sample::select(neighbors()),
            prop::sample::select(specials()),
            prop::sample::select(fixed()),
            any::<u32>().prop_filter_map("a finite f32 below another", |bits| {
                let low = f32::from_bits(bits);
                let high = low.next_up();
                high.is_finite()
                    .then(|| (f64::from(low) + f64::from(high)) / 2.0)
            }),
        ]
    }

    /// the wire value as an `f64`, and whether it is over range, for an integer variation with
    /// the range `[min, max]`: NaN is 0, values past the range clamp, and the rest truncate toward
    /// zero
    pub(crate) fn integer(value: f64, min: f64, max: f64) -> (f64, bool) {
        if value.is_nan() {
            (0.0, true)
        } else if value < min {
            (min, true)
        } else if value > max {
            (max, true)
        } else {
            (value.trunc(), false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_16_bit_counter_keeps_the_low_16_bits() {
        assert_eq!(low_16_bits(0x0000_FFFF), 0xFFFF);
        assert_eq!(low_16_bits(0x0001_0000), 0);
        assert_eq!(low_16_bits(0x1234_5678), 0x5678);
    }

    /// Property: for an analog input, a frozen analog input and an analog output status with any
    /// value and flags, `to_i16` and `to_i32` give 0 for NaN, clamp values past the range and
    /// truncate the rest toward zero; `to_f32` keeps NaN and the infinities, clamps finite values
    /// past the f32 range, and rounds the rest to the nearest f32, ties to even, keeping the sign
    /// of zero. The flags are kept, with OVER_RANGE added exactly when the value was NaN (for the
    /// integers) or clamped.
    ///
    /// The oracle is independent: [`analog_model`] predicts the wire value as an `f64`, which
    /// every `i16`, `i32` and `f32` converts to exactly, and never converts a float with `as`; the
    /// f32 rounding check `rounds_to` has its own test. Master extraction's property in
    /// `master/write_extract_tests.rs` shares the integer model, so a mistake in it would hide
    /// from both.
    ///
    /// The generator draws every f64 bit pattern, values within 2 of each limit, the limits and
    /// their neighbors, NaN of both signs, the infinities, -0.0, subnormals, the values on both
    /// sides of rounding past `f32::MAX`, and the midpoints between adjacent f32 values, where
    /// rounding breaks a tie, with any flags byte. An exact limit is one choice among many, so
    /// `edge_values_match_the_model` runs every edge in each run. The three types are every
    /// implementation of `AnalogConversions`; which conversion each variation uses is left to
    /// master extraction's property.
    mod conversion_properties {
        use super::*;
        use proptest::prelude::*;

        fn expected_flags(flags: Flags, over_range: bool) -> Flags {
            if over_range {
                flags | Flags::OVER_RANGE
            } else {
                flags
            }
        }

        /// whether a finite `value` within the f32 range rounds to `actual`: the nearest f32, with
        /// a tie going to the even one, keeping the sign of zero
        fn rounds_to(value: f64, actual: f32) -> bool {
            if !actual.is_finite() || actual.is_sign_negative() != value.is_sign_negative() {
                return false;
            }
            // the midpoint of two adjacent f32 values is exact in f64
            let midpoint = |other: f32| (f64::from(actual) + f64::from(other)) / 2.0;
            let even = actual.to_bits() & 1 == 0;
            let within = |bound: f64, past: core::cmp::Ordering| match value.partial_cmp(&bound) {
                Some(core::cmp::Ordering::Equal) => even,
                Some(order) => order != past,
                None => false,
            };
            // past f32::MAX or f32::MIN there is no neighbor, and the value is in range
            let below = actual.next_down();
            let above = actual.next_up();
            (!below.is_finite() || within(midpoint(below), core::cmp::Ordering::Less))
                && (!above.is_finite() || within(midpoint(above), core::cmp::Ordering::Greater))
        }

        /// whether `to_f32` of `value` with `flags` may give `actual`
        fn f32_conversion_is_correct(
            value: f64,
            flags: Flags,
            (actual_flags, actual): (Flags, f32),
        ) -> bool {
            let f32_max = f64::from(f32::MAX);
            if value.is_nan() {
                actual.is_nan() && actual_flags == flags
            } else if value.is_infinite() {
                actual.is_infinite()
                    && actual.is_sign_negative() == value.is_sign_negative()
                    && actual_flags == flags
            } else if value.abs() > f32_max {
                let clamped = if value > 0.0 { f32::MAX } else { f32::MIN };
                actual.to_bits() == clamped.to_bits() && actual_flags == flags | Flags::OVER_RANGE
            } else {
                rounds_to(value, actual) && actual_flags == flags
            }
        }

        #[test]
        fn the_f32_model_rejects_incorrect_conversions() {
            let flags = Flags::ONLINE;
            let correct =
                |value: f64, actual: f32| f32_conversion_is_correct(value, flags, (flags, actual));
            assert!(correct(1.0, 1.0));
            assert!(!correct(1.0, 0.0));
            assert!(!correct(1.0, f32::NAN));
            assert!(!correct(1.0, 1.0f32.next_up()));
            assert!(!correct(1.0, 1.0f32.next_down()));
            assert!(!correct(1.0, f32::INFINITY));
            assert!(!correct(-1e-300, 0.0));
            assert!(correct(-1e-300, -0.0));
            assert!(!correct(f64::NAN, 0.0));
            assert!(!correct(f64::INFINITY, f32::MAX));
            // 1 + 2^-24 is halfway between 1, which is even, and the next f32, which is odd
            let tie = 1.0 + 2f64.powi(-24);
            assert!(correct(tie, 1.0));
            assert!(!correct(tie, 1.0f32.next_up()));
            // halfway between that odd f32 and the next even one
            let tie = 1.0 + 3.0 * 2f64.powi(-24);
            assert!(correct(tie, 1.0f32.next_up().next_up()));
            assert!(!correct(tie, 1.0f32.next_up()));
            // the flags are part of the result
            assert!(!f32_conversion_is_correct(
                1.0,
                flags,
                (flags | Flags::OVER_RANGE, 1.0)
            ));
            assert!(!f32_conversion_is_correct(
                f64::MAX,
                flags,
                (flags, f32::MAX)
            ));
        }

        fn check<T: AnalogConversions>(measurement: T, value: f64, flags: Flags) {
            let (expected, over_range) =
                analog_model::integer(value, i16::MIN.into(), i16::MAX.into());
            let (actual_flags, actual) = measurement.to_i16();
            assert_eq!(f64::from(actual), expected, "{value}");
            assert_eq!(actual_flags, expected_flags(flags, over_range), "{value}");

            let (expected, over_range) =
                analog_model::integer(value, i32::MIN.into(), i32::MAX.into());
            let (actual_flags, actual) = measurement.to_i32();
            assert_eq!(f64::from(actual), expected, "{value}");
            assert_eq!(actual_flags, expected_flags(flags, over_range), "{value}");

            let actual = measurement.to_f32();
            assert!(
                f32_conversion_is_correct(value, flags, actual),
                "{value} -> {actual:?}"
            );
        }

        /// checks each analog type that converts to the wire
        fn check_all(value: f64, flags: Flags) {
            let time = Time::unsynchronized(0);
            check(AnalogInput::new(value, flags, time), value, flags);
            check(AnalogOutputStatus::new(value, flags, time), value, flags);
        }

        #[test]
        fn edge_values_match_the_model() {
            for value in analog_model::edges() {
                check_all(value, Flags::ONLINE);
            }
        }

        proptest! {
            #![proptest_config(crate::util::test_support::proptest_config(1024))]

            #[test]
            fn analog_conversions_match_the_model(value in analog_model::value(), flags in any::<u8>()) {
                check_all(value, Flags::new(flags));
            }
        }
    }
}
