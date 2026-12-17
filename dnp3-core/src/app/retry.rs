// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::time::Duration;

use crate::app::Period;

/// Parameterizes the minimum and maximum delays between retries
/// for a retry strategy based on exponential backoff
///
/// The default is a minimum of 1 second and a maximum of 10 seconds.
#[derive(Copy, Clone, Debug)]
pub struct RetryStrategy {
    min_delay: Duration,
    max_delay: Duration,
}

impl RetryStrategy {
    /// construct a `RetryStrategy`
    ///
    /// `min_delay` - the minimum amount of time for the retry
    /// `max_delay` - the maximum amount of time for the retry
    ///
    /// If `min_delay` is greater than `max_delay`, the two are swapped.
    pub fn new(min_delay: Period, max_delay: Period) -> Self {
        let (min_delay, max_delay) = (Duration::from(min_delay), Duration::from(max_delay));
        let (min_delay, max_delay) = if min_delay <= max_delay {
            (min_delay, max_delay)
        } else {
            (max_delay, min_delay)
        };
        Self {
            min_delay,
            max_delay,
        }
    }
}

impl Default for RetryStrategy {
    fn default() -> Self {
        Self::new(Period::from_secs(1), Period::from_secs(10))
    }
}

/// The delays between attempts that a [`RetryStrategy`] gives: its minimum delay after the first
/// failure, then double the delay before, up to its maximum, until an attempt succeeds
#[derive(Clone, Debug)]
#[expect(
    missing_copy_implementations,
    reason = "stateful: a copy would go on from a delay its original has since moved past"
)]
pub struct ExponentialBackOff {
    strategy: RetryStrategy,
    last: Option<Duration>,
}

impl ExponentialBackOff {
    /// The delays of `strategy`, starting over
    pub fn new(strategy: RetryStrategy) -> Self {
        Self {
            strategy,
            last: None,
        }
    }

    /// An attempt succeeded: the next failure waits the minimum delay again
    pub fn on_success(&mut self) {
        self.last = None;
    }

    /// An attempt failed: the delay before the next one
    pub fn on_failure(&mut self) -> Duration {
        match self.last {
            Some(x) => {
                let max = self.strategy.max_delay;
                let next = x.checked_mul(2).unwrap_or(max).min(max);
                self.last = Some(next);
                next
            }
            None => {
                self.last = Some(self.strategy.min_delay);
                self.strategy.min_delay
            }
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    fn delays(strategy: RetryStrategy) -> Vec<Duration> {
        let mut backoff = ExponentialBackOff::new(strategy);
        (0..4).map(|_| backoff.on_failure()).collect()
    }

    /// Catches a backoff that doesn't double the delay, or doesn't hold it at the maximum (going
    /// on to 8 ms)
    #[test]
    fn doubles_from_the_minimum_up_to_the_maximum() {
        let strategy = RetryStrategy::new(Period::from_millis(1), Period::from_millis(5));
        assert_eq!(
            delays(strategy),
            [1, 2, 4, 5].map(Duration::from_millis).to_vec()
        );
    }

    /// Catches doubling that overflows: unchecked, it panics, and an overflow taken as zero, as
    /// the minimum or as the delay before gives a delay below the maximum
    #[test]
    fn doubling_past_the_longest_duration_goes_to_the_maximum() {
        let min = Duration::from_secs(u64::MAX / 2 + 1);
        let strategy =
            RetryStrategy::new(Period::saturating(min), Period::saturating(Duration::MAX));
        assert_eq!(
            delays(strategy),
            [min, Duration::MAX, Duration::MAX, Duration::MAX].to_vec()
        );
    }

    /// Catches a success that doesn't reset the delay, so failures after a reconnect keep
    /// growing from where the earlier failures left off
    #[test]
    fn success_restarts_from_min_delay() {
        let strategy = RetryStrategy::new(Period::from_secs(1), Period::from_secs(10));
        let mut backoff = ExponentialBackOff::new(strategy);
        assert_eq!(backoff.on_failure(), Duration::from_secs(1));
        assert_eq!(backoff.on_failure(), Duration::from_secs(2));
        backoff.on_success();
        assert_eq!(backoff.on_failure(), Duration::from_secs(1));
        assert_eq!(backoff.on_failure(), Duration::from_secs(2));
    }

    /// Catches reversed bounds kept as given, so the first delay is the longer one and the
    /// backoff never grows, or swapped into equal bounds
    #[test]
    fn reversed_delays_are_swapped() {
        let strategy = RetryStrategy::new(Period::from_secs(10), Period::from_secs(1));
        assert_eq!(strategy.min_delay, Duration::from_secs(1));
        assert_eq!(strategy.max_delay, Duration::from_secs(10));
        assert_eq!(
            delays(strategy),
            [1, 2, 4, 8].map(Duration::from_secs).to_vec()
        );
    }
}
