// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Conversions from `f64`, which only `as` provides. To an integer, `as` truncates toward zero,
//! saturates at the integer's bounds, and turns NaN into zero
#![expect(
    clippy::as_conversions,
    reason = "as is the only conversion from a float to an integer or to f32"
)]

pub(crate) fn f64_to_i16(value: f64) -> i16 {
    value as i16
}

pub(crate) fn f64_to_i32(value: f64) -> i32 {
    value as i32
}

pub(crate) fn f64_to_u16(value: f64) -> u16 {
    value as u16
}

pub(crate) fn f64_to_u32(value: f64) -> u32 {
    value as u32
}

/// rounds to the nearest `f32`, and saturates to infinity past its range
pub(crate) fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

/// Rounds half away from zero, like `f64::round`, then converts as [`f64_to_u16`] does: below 0
/// gives 0, past the range gives `u16::MAX` and NaN gives 0. `f64::round` needs std.
pub(crate) fn round_to_u16(value: f64) -> u16 {
    let truncated = f64_to_u16(value);
    // exact below u16::MAX + 1, and at least 1 past it
    let fraction = value - f64::from(truncated);
    if fraction >= 0.5 {
        truncated.saturating_add(1)
    } else {
        truncated
    }
}

/// Rounds half away from zero, like `f64::round`, then converts as [`f64_to_u32`] does: below 0
/// gives 0, past the range gives `u32::MAX` and NaN gives 0. `f64::round` needs std.
pub(crate) fn round_to_u32(value: f64) -> u32 {
    let truncated = f64_to_u32(value);
    // exact below u32::MAX + 1, and at least 1 past it
    let fraction = value - f64::from(truncated);
    if fraction >= 0.5 {
        truncated.saturating_add(1)
    } else {
        truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_conversions_truncate_and_saturate() {
        assert_eq!(f64_to_i16(-1.9), -1);
        assert_eq!(f64_to_i16(1e9), i16::MAX);
        assert_eq!(f64_to_i32(-1e12), i32::MIN);
        assert_eq!(f64_to_u16(-5.0), 0);
        assert_eq!(f64_to_u32(f64::INFINITY), u32::MAX);
        assert_eq!(f64_to_u16(f64::NAN), 0);
    }

    #[test]
    fn f32_conversion_rounds_and_saturates() {
        assert_eq!(f64_to_f32(0.5).to_bits(), 0.5f32.to_bits());
        assert_eq!(f64_to_f32(f64::MAX).to_bits(), f32::INFINITY.to_bits());
    }

    /// The rounding conversions against the std composition they replace,
    /// `f64_to_u16(value.round())` and `f64_to_u32(value.round())`, compared on the integer each
    /// writes. Rounding goes wrong at and next to half-integers and the boundaries of the integer
    /// range, which arbitrary floats almost never hit, so the seeded inputs cover them and the
    /// property covers everything else.
    mod rounding {
        use proptest::prelude::*;

        use super::*;

        fn std_u16(value: f64) -> u16 {
            f64_to_u16(value.round())
        }

        fn std_u32(value: f64) -> u32 {
            f64_to_u32(value.round())
        }

        /// `value` and the floats on either side of it
        fn with_neighbors(value: f64) -> [f64; 3] {
            [value.next_down(), value, value.next_up()]
        }

        fn seeds() -> Vec<f64> {
            let centers = [
                0.0,
                0.5,
                1.0,
                1.5,
                2.5,
                3.5,
                4_503_599_627_370_495.5, // the largest half-integer
                4503599627370496.0,      // 2^52, where every float is an integer
                f64::from(u16::MAX) - 0.5,
                f64::from(u16::MAX),
                f64::from(u16::MAX) + 0.5,
                f64::from(u16::MAX) + 1.0,
                f64::from(u32::MAX) - 0.5,
                f64::from(u32::MAX),
                f64::from(u32::MAX) + 0.5,
                f64::from(u32::MAX) + 1.0,
                f64::MAX,
                f64::MIN_POSITIVE,
                f64::from_bits(1), // the smallest subnormal
            ];
            let mut seeds: Vec<f64> = centers
                .into_iter()
                .flat_map(|x| [x, -x])
                .flat_map(with_neighbors)
                .collect();
            seeds.extend([f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -f64::NAN]);
            seeds
        }

        #[test]
        fn rounding_matches_std_at_half_integers_and_boundaries() {
            for value in seeds() {
                assert_eq!(round_to_u16(value), std_u16(value), "{value:e}");
                assert_eq!(round_to_u32(value), std_u32(value), "{value:e}");
            }
        }

        /// any float, or one in or near the range of either integer
        fn value() -> impl Strategy<Value = f64> {
            prop_oneof![
                any::<u64>().prop_map(f64::from_bits),
                -2.0..f64::from(u16::MAX) + 2.0,
                -2.0..f64::from(u32::MAX) + 2.0,
            ]
        }

        proptest! {
            #![proptest_config(crate::util::test_support::proptest_config(4096))]

            #[test]
            fn rounding_matches_std(value in value()) {
                prop_assert_eq!(round_to_u16(value), std_u16(value));
                prop_assert_eq!(round_to_u32(value), std_u32(value));
            }
        }
    }
}
