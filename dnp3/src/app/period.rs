// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::time::Duration;

use crate::util::clock::MonotonicTime;

/// How long to wait between repeated actions, such as sending keep-alives
///
/// Unlike a [`Timeout`](crate::app::Timeout), which bounds a wait for a reply, a period has no
/// maximum. Shorter values than [`Period::MIN`] are raised to it, since a zero period would repeat
/// the action without pause.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serialization", derive(serde::Serialize))]
#[cfg_attr(feature = "serialization", serde(into = "Duration"))]
pub struct Period(Duration);

impl Period {
    /// The shortest period, which shorter ones are raised to
    pub const MIN: Duration = Duration::from_millis(1);

    /// construct from a duration, raising it to [`Period::MIN`] if it is shorter
    pub const fn saturating(value: Duration) -> Self {
        // Duration's comparison operators are not const; as_nanos() is lossless (u128).
        if value.as_nanos() < Self::MIN.as_nanos() {
            return Self(Self::MIN);
        }
        Self(value)
    }

    /// The time one period after `now`, saturating at the end of time
    pub(crate) fn deadline(self, now: MonotonicTime) -> MonotonicTime {
        now.saturating_add(self.0)
    }
}

impl From<Period> for Duration {
    fn from(value: Period) -> Self {
        value.0
    }
}

/// Deserializes from a duration, raising it to [`Period::MIN`] as [`Period::saturating`] does
#[cfg(feature = "serialization")]
impl<'de> serde::Deserialize<'de> for Period {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Duration::deserialize(deserializer).map(Self::saturating)
    }
}

#[cfg(test)]
mod test {
    use super::*;

    // catches a period that keeps a value shorter than the minimum, or caps a long one
    #[test]
    fn only_the_minimum_is_enforced() {
        let cases = [
            (Duration::ZERO, Period::MIN),
            (Duration::from_nanos(999_999), Period::MIN),
            (Period::MIN, Period::MIN),
            (
                Duration::from_secs(30 * 24 * 60 * 60),
                Duration::from_secs(30 * 24 * 60 * 60),
            ),
            (Duration::MAX, Duration::MAX),
        ];

        for (input, expected) in cases {
            assert_eq!(
                Duration::from(Period::saturating(input)),
                expected,
                "{input:?}"
            );
        }
    }

    // catches deserialization that skips the minimum
    #[cfg(feature = "serialization")]
    #[test]
    fn deserialization_raises_to_the_minimum() {
        let json = serde_json::to_string(&Duration::ZERO).unwrap();
        let period = serde_json::from_str::<Period>(&json).unwrap();
        assert_eq!(Duration::from(period), Period::MIN);
    }
}
