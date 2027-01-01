// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::time::Duration;

use crate::app::Timestamp;

const NANOS_PER_SEC: u32 = 1_000_000_000;

/// `a - b`, or `None` if `b` is longer
///
/// This is [`Duration::checked_sub`] without its carry into the seconds, which can't happen, but
/// the no-panic check can't tell.
pub(crate) fn checked_sub(a: Duration, b: Duration) -> Option<Duration> {
    let secs = a.as_secs().checked_sub(b.as_secs())?;
    let (a, b) = (a.subsec_nanos(), b.subsec_nanos());
    let (secs, nanos) = match a.checked_sub(b) {
        Some(nanos) => (secs, nanos),
        None => (
            secs.checked_sub(1)?,
            NANOS_PER_SEC.saturating_sub(b).saturating_add(a),
        ),
    };
    Duration::from_secs(secs).checked_add(Duration::from_nanos(nanos.into()))
}

/// A point in time on a clock that never goes backwards, measured from an epoch you choose
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MonotonicTime(Duration);

impl MonotonicTime {
    /// Construct a monotonic time at `elapsed` since the clock's epoch.
    pub const fn from_elapsed(elapsed: Duration) -> Self {
        Self(elapsed)
    }

    /// The time elapsed since the clock's epoch
    pub const fn to_elapsed(self) -> Duration {
        self.0
    }

    /// Add `duration`, saturating at [`Duration::MAX`] instead of overflowing.
    pub(crate) fn saturating_add(self, duration: Duration) -> Self {
        Self(self.0.saturating_add(duration))
    }

    /// Duration elapsed since `earlier`, or `None` if `self < earlier`.
    pub(crate) fn checked_duration_since(self, earlier: Self) -> Option<Duration> {
        checked_sub(self.0, earlier.0)
    }
}

#[cfg(feature = "master")]
impl MonotonicTime {
    /// Add `duration`, or `None` if the result can't be represented.
    pub(crate) fn checked_add(self, duration: Duration) -> Option<Self> {
        self.0.checked_add(duration).map(Self)
    }
}

/// One reading of the clock: the monotonic time, and the wall time if there is one
///
/// Only a master uses the wall time, to synchronize an outstation's clock.
#[derive(Copy, Clone, Debug)]
pub struct Now {
    pub(crate) monotonic: MonotonicTime,
    pub(crate) wall: Option<Timestamp>,
}

impl Now {
    /// The time `monotonic` on the monotonic clock, and `wall` on the wall clock, if there is one
    pub const fn new(monotonic: MonotonicTime, wall: Option<Timestamp>) -> Self {
        Self { monotonic, wall }
    }

    /// The time on the monotonic clock
    pub const fn monotonic(&self) -> MonotonicTime {
        self.monotonic
    }

    /// The time on the wall clock, if there is one
    pub const fn wall(&self) -> Option<Timestamp> {
        self.wall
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

    // catches a borrow from the seconds that's missed, taken twice or taken from zero
    #[test]
    fn the_time_between_two_times_is_the_difference_of_their_durations() {
        let nanos = [0, 1, 499_999_999, 500_000_000, 999_999_998, 999_999_999];
        let times: Vec<Duration> = [0, 1, 2, u64::MAX / 2, u64::MAX - 1, u64::MAX]
            .into_iter()
            .flat_map(|secs| {
                nanos.map(|nanos| {
                    Duration::from_secs(secs).saturating_add(Duration::from_nanos(nanos))
                })
            })
            .collect();
        for (now, earlier) in times
            .iter()
            .flat_map(|x| times.iter().map(move |y| (*x, *y)))
        {
            let [from, to] = [earlier, now].map(MonotonicTime::from_elapsed);
            assert_eq!(
                to.checked_duration_since(from),
                now.checked_sub(earlier),
                "{now:?} - {earlier:?}"
            );
        }
    }
}
