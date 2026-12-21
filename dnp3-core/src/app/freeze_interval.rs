// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::variations::Group50Var2;
use crate::app::Timestamp;

/// This object maps to the fields of g50v2
///
/// The master rejects a value whose time and interval decode as another variant: for example
/// `PeriodicallyFreezeRelative(0)` would decode as `FreezeOnceImmediately`. Values built with
/// [`FreezeInterval::new`] always decode as themselves.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FreezeInterval {
    /// Freeze once immediately
    FreezeOnceImmediately,
    /// Freeze once at the specified time
    FreezeOnceAtTime(Timestamp),
    /// Periodically freeze at intervals relative to the timestamp
    PeriodicallyFreeze(Timestamp, u32),
    /// Periodically freeze at intervals relative to the beginning of the current hour
    PeriodicallyFreezeRelative(u32),
}

impl FreezeInterval {
    /// construct a new `FreezeInterval` from the raw timestamp and interval fields
    pub fn new(timestamp: Timestamp, interval: u32) -> Self {
        match (timestamp.raw_value(), interval) {
            (0, 0) => Self::FreezeOnceImmediately,
            (_, 0) => Self::FreezeOnceAtTime(timestamp),
            (0, _) => Self::PeriodicallyFreezeRelative(interval),
            (_, _) => Self::PeriodicallyFreeze(timestamp, interval),
        }
    }

    /// decompose a `FreezeInterval` into the raw timestamp and interval fields
    pub fn time_and_interval(&self) -> (Timestamp, u32) {
        match self {
            FreezeInterval::FreezeOnceImmediately => (Timestamp::zero(), 0),
            FreezeInterval::FreezeOnceAtTime(t) => (*t, 0),
            FreezeInterval::PeriodicallyFreeze(t, i) => (*t, *i),
            FreezeInterval::PeriodicallyFreezeRelative(i) => (Timestamp::zero(), *i),
        }
    }
}

impl From<Group50Var2> for FreezeInterval {
    fn from(value: Group50Var2) -> Self {
        Self::new(value.time, value.interval)
    }
}

impl From<FreezeInterval> for Group50Var2 {
    fn from(value: FreezeInterval) -> Self {
        let (time, interval) = value.time_and_interval();
        Self { time, interval }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freeze_interval_maps_each_shape_of_time_and_interval() {
        let time = Timestamp::new(0xFF);
        let cases = [
            (Timestamp::zero(), 0, FreezeInterval::FreezeOnceImmediately),
            (time, 0, FreezeInterval::FreezeOnceAtTime(time)),
            (
                Timestamp::zero(),
                1000,
                FreezeInterval::PeriodicallyFreezeRelative(1000),
            ),
            (time, 1000, FreezeInterval::PeriodicallyFreeze(time, 1000)),
        ];

        for (time, interval, expected) in cases {
            assert_eq!(FreezeInterval::new(time, interval), expected);
            assert_eq!(expected.time_and_interval(), (time, interval));

            let g50v2 = Group50Var2 { time, interval };
            assert_eq!(FreezeInterval::from(g50v2), expected);
            assert_eq!(Group50Var2::from(expected), g50v2);
        }
    }
}
