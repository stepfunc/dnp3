// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::time::Duration;

use crate::app::Timestamp;

/// Monotonic, runtime-independent point in time measured from a clock's epoch.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MonotonicTime(Duration);

impl MonotonicTime {
    /// Construct a monotonic time at `elapsed` since the clock's epoch.
    pub const fn from_elapsed(elapsed: Duration) -> Self {
        Self(elapsed)
    }

    /// The time elapsed since the clock's epoch, so a driver can sleep against the same epoch
    pub const fn to_elapsed(self) -> Duration {
        self.0
    }

    /// Add `duration`, or `None` if the result can't be represented.
    pub(crate) fn checked_add(self, duration: Duration) -> Option<Self> {
        self.0.checked_add(duration).map(Self)
    }

    /// Add `duration`, saturating at [`Duration::MAX`] instead of overflowing.
    pub(crate) fn saturating_add(self, duration: Duration) -> Self {
        Self(self.0.saturating_add(duration))
    }

    /// Duration elapsed since `earlier`, or `None` if `self < earlier`.
    pub(crate) fn checked_duration_since(self, earlier: Self) -> Option<Duration> {
        self.0.checked_sub(earlier.0)
    }

    /// Duration elapsed since `earlier`, or [`Duration::ZERO`] if `self <= earlier`.
    pub fn saturating_duration_since(self, earlier: Self) -> Duration {
        self.0.saturating_sub(earlier.0)
    }
}

/// A clock read once for an operation: its monotonic time, and its wall time, which a master's
/// time sync uses
#[derive(Copy, Clone, Debug)]
pub struct Now {
    pub(crate) monotonic: MonotonicTime,
    pub(crate) wall: Option<Timestamp>,
}

impl Now {
    /// The time `monotonic` on the driver's monotonic clock, and `wall` on its wall clock, if it
    /// has one
    pub const fn new(monotonic: MonotonicTime, wall: Option<Timestamp>) -> Self {
        Self { monotonic, wall }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_time_ordering_and_arithmetic() {
        let t0 = MonotonicTime::from_elapsed(Duration::ZERO);
        let t1 = t0.saturating_add(Duration::from_secs(5));
        let t2 = t1.saturating_add(Duration::from_millis(250));

        assert!(t0 < t1);
        assert!(t1 < t2);
        assert_eq!(t1.checked_duration_since(t0), Some(Duration::from_secs(5)));
        assert_eq!(
            t2.checked_duration_since(t1),
            Some(Duration::from_millis(250))
        );
        assert_eq!(t1.checked_duration_since(t1), Some(Duration::ZERO));
        assert_eq!(t0.checked_duration_since(t1), None);

        assert_eq!(
            t2.saturating_duration_since(t0),
            Duration::from_millis(5250)
        );
        assert_eq!(t0.saturating_duration_since(t2), Duration::ZERO);
    }

    #[test]
    fn monotonic_time_saturates_at_duration_max() {
        let max = MonotonicTime::from_elapsed(Duration::MAX);
        let t = MonotonicTime::from_elapsed(Duration::from_secs(10));

        assert_eq!(t.saturating_add(Duration::MAX), max);
        assert_eq!(max.saturating_add(Duration::from_nanos(1)), max);
        assert_eq!(max.checked_duration_since(max), Some(Duration::ZERO));
        assert_eq!(
            max.checked_duration_since(t),
            Duration::MAX.checked_sub(Duration::from_secs(10))
        );
    }
}
