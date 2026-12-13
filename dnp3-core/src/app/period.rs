// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::time::Duration;

use crate::util::clock::MonotonicTime;

/// A length of time of at least [`Period::MIN`], such as a timeout or the time between polls
///
/// Every constructor raises a shorter value to [`Period::MIN`], since a zero timeout would expire
/// at once and a zero period would repeat an action without pause. There is no maximum.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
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

    /// construct from a count of seconds, raising zero to [`Period::MIN`]
    pub const fn from_secs(secs: u64) -> Self {
        Self::saturating(Duration::from_secs(secs))
    }

    /// construct from a count of milliseconds, raising zero to [`Period::MIN`]
    pub const fn from_millis(millis: u64) -> Self {
        Self::saturating(Duration::from_millis(millis))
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

impl core::fmt::Display for Period {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{} ms", self.0.as_millis())
    }
}

#[cfg(test)]
mod test {
    use super::*;

    const JUST_OVER_ONE_HOUR: Duration = Duration::from_nanos(3_600_000_000_001);

    fn saturating(value: Duration) -> Duration {
        Period::saturating(value).into()
    }

    fn from_millis(value: u64) -> Duration {
        Period::from_millis(value).into()
    }

    fn from_secs(value: u64) -> Duration {
        Period::from_secs(value).into()
    }

    /// Catches `saturating` keeping a value below the minimum (zero or 999,999 ns), dropping
    /// sub-millisecond precision, or capping a long value (the old one-hour maximum or any other).
    #[test]
    fn saturating_only_raises_values_below_the_minimum() {
        assert_eq!(saturating(Duration::ZERO), Period::MIN);
        assert_eq!(saturating(Duration::from_nanos(999_999)), Period::MIN);
        assert_eq!(saturating(Duration::from_millis(1)), Period::MIN);
        assert_eq!(
            saturating(Duration::from_nanos(1_000_001)),
            Duration::from_nanos(1_000_001)
        );
        assert_eq!(saturating(JUST_OVER_ONE_HOUR), JUST_OVER_ONE_HOUR);
        assert_eq!(saturating(Duration::MAX), Duration::MAX);
    }

    /// Catches `from_millis` keeping zero, scaling its argument wrongly (as seconds, say) or
    /// capping a long value.
    #[test]
    fn from_millis_only_raises_zero() {
        assert_eq!(from_millis(0), Period::MIN);
        assert_eq!(from_millis(1), Period::MIN);
        assert_eq!(
            from_millis(3_600_001),
            Duration::from_nanos(3_600_001_000_000)
        );
        assert_eq!(from_millis(u64::MAX), Duration::from_millis(u64::MAX));
    }

    /// Catches `from_secs` keeping zero, scaling its argument wrongly (as milliseconds, say) or
    /// capping a long value.
    #[test]
    fn from_secs_only_raises_zero() {
        assert_eq!(from_secs(0), Period::MIN);
        assert_eq!(from_secs(1), Duration::from_nanos(1_000_000_000));
        assert_eq!(from_secs(3601), Duration::from_nanos(3_601_000_000_000));
        assert_eq!(from_secs(u64::MAX), Duration::from_secs(u64::MAX));
    }
}
