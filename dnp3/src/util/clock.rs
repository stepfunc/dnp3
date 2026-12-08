// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::time::{Duration, SystemTime};

use dnp3_core::app::Timestamp;
use dnp3_core::driver::{MonotonicTime, Now};

/// Monotonic clock backed by [`tokio::time::Instant`], capturing its epoch once at creation.
#[derive(Copy, Clone, Debug)]
pub(crate) struct TokioClock {
    epoch: tokio::time::Instant,
}

impl TokioClock {
    /// The time a clock tells when it's created
    pub(crate) const START: MonotonicTime = MonotonicTime::from_elapsed(Duration::ZERO);

    /// Capture the current Tokio instant as the epoch for this clock.
    pub(crate) fn new() -> Self {
        Self {
            epoch: tokio::time::Instant::now(),
        }
    }

    fn elapsed(self, instant: tokio::time::Instant) -> MonotonicTime {
        MonotonicTime::from_elapsed(instant.saturating_duration_since(self.epoch))
    }

    /// Convert a [`MonotonicTime`] into a [`tokio::time::Instant`] sleep deadline.
    ///
    /// A deadline that has passed keeps its own instant, though [`Self::sleep_until`] doesn't
    /// sleep for one. A future deadline clamps excessively large delays so it can always be
    /// represented.
    pub(crate) fn to_tokio_instant(self, target: MonotonicTime) -> tokio::time::Instant {
        let now = tokio::time::Instant::now();
        let remaining = target
            .to_elapsed()
            .saturating_sub(self.elapsed(now).to_elapsed());
        if remaining.is_zero() {
            return self.epoch.checked_add(target.to_elapsed()).unwrap_or(now);
        }
        crate::util::deadline::deadline(now, remaining)
    }

    /// Sleep until `deadline`, or stay pending forever when `deadline` is `None`. A deadline
    /// already reached returns at once, without a sleep: Tokio rounds one up to its next
    /// millisecond, so a core waiting until the time it was polled at would wait a tick
    pub(crate) async fn sleep_until(self, deadline: Option<MonotonicTime>) {
        match deadline {
            Some(target) if target <= self.now() => {}
            Some(target) => tokio::time::sleep_until(self.to_tokio_instant(target)).await,
            None => std::future::pending().await,
        }
    }
}

impl TokioClock {
    /// The current monotonic time
    pub(crate) fn now(&self) -> MonotonicTime {
        self.elapsed(tokio::time::Instant::now())
    }

    /// The system time, or `None` if it can't be represented as a timestamp
    pub(crate) fn wall_time(&self) -> Option<Timestamp> {
        Timestamp::try_from_system_time(SystemTime::now())
    }

    /// Read the clock: its monotonic time and the system time
    pub(crate) fn read(&self) -> Now {
        Now::new(self.now(), self.wall_time())
    }
}

#[cfg(test)]
mod tests {
    use dnp3_core::app::Timestamp;
    use dnp3_core::driver::MonotonicTime;

    use crate::util::clock::TokioClock;

    use std::time::Duration;

    use crate::util::clock::SystemTime;

    #[tokio::test(start_paused = true)]
    async fn tokio_clock_advances_monotonically_from_epoch() {
        let clock = TokioClock::new();
        assert_eq!(clock.now(), MonotonicTime::from_elapsed(Duration::ZERO));

        tokio::time::advance(Duration::from_secs(12)).await;
        assert_eq!(
            clock.now(),
            MonotonicTime::from_elapsed(Duration::from_secs(12))
        );

        tokio::time::advance(Duration::from_millis(345)).await;
        assert_eq!(
            clock.now(),
            MonotonicTime::from_elapsed(Duration::from_millis(12_345))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn tokio_clock_converts_and_clamps_deadlines() {
        let clock = TokioClock::new();
        tokio::time::advance(Duration::from_secs(10)).await;

        let tokio_now = tokio::time::Instant::now();
        let now = clock.now();

        // ordinary future deadline
        let delay = Duration::from_secs(5);
        assert_eq!(
            clock.to_tokio_instant(MonotonicTime::from_elapsed(
                now.to_elapsed().saturating_add(delay)
            )),
            tokio_now.checked_add(delay).unwrap()
        );

        // past and current deadlines keep their own instant
        let epoch = tokio_now.checked_sub(Duration::from_secs(10)).unwrap();
        assert_eq!(
            clock.to_tokio_instant(MonotonicTime::from_elapsed(Duration::from_secs(3))),
            epoch.checked_add(Duration::from_secs(3)).unwrap()
        );
        assert_eq!(clock.to_tokio_instant(now), tokio_now);

        // Duration::MAX saturates and clamps without panicking
        let max_target =
            MonotonicTime::from_elapsed(now.to_elapsed().saturating_add(Duration::MAX));
        assert_eq!(
            clock.to_tokio_instant(max_target),
            crate::util::deadline::deadline(tokio_now, Duration::MAX)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn tokio_clock_handles_deadlines_past_max_delay_uptime() {
        let clock = TokioClock::new();
        // advance past the 30-year clamp window in deadline.rs
        tokio::time::advance(Duration::from_secs(1_000_000_000)).await;

        let tokio_now = tokio::time::Instant::now();
        let delay = Duration::from_secs(5);
        let target = MonotonicTime::from_elapsed(clock.now().to_elapsed().saturating_add(delay));

        assert_eq!(
            clock.to_tokio_instant(target),
            tokio_now.checked_add(delay).unwrap()
        );
    }

    // catches a sleep until a deadline already reached that is given to Tokio, which rounds it
    // up to its next millisecond: a core that waits until the time it was polled at, to be
    // polled again at once, would wait a tick each time
    #[tokio::test(start_paused = true)]
    async fn sleeping_until_a_deadline_already_reached_takes_no_time() {
        let clock = TokioClock::new();
        tokio::time::advance(Duration::from_micros(250)).await;
        let now = clock.now();

        clock.sleep_until(Some(now)).await;

        assert_eq!(clock.now(), now);
    }

    // catches a Tokio clock without the system time, which fails every time sync of the master
    #[test]
    fn tokio_clock_wall_time_is_the_system_time() {
        let clock = TokioClock::new();
        let before = Timestamp::try_from_system_time(SystemTime::now()).unwrap();
        let time = clock.wall_time().unwrap().raw_value();
        let after = Timestamp::try_from_system_time(SystemTime::now()).unwrap();
        assert!(
            (before.raw_value()..=after.raw_value()).contains(&time),
            "{time}"
        );
    }
}
