// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Times, durations and optional settings drawn from the input

use core::time::Duration;

use super::app::{Period, Timestamp};
use super::driver::{MonotonicTime, Now};
use super::input::Source;

/// Every duration, not only whole milliseconds, whose narrower range the optimizer would use
pub(super) fn duration(source: &mut Source) -> Duration {
    Duration::from_nanos(source.u64()).saturating_add(Duration::from_secs(source.u64()))
}

pub(super) fn period(source: &mut Source) -> Period {
    Period::saturating(duration(source))
}

/// What `value` draws, or none
pub(super) fn maybe<T, F: FnOnce(&mut Source) -> T>(source: &mut Source, value: F) -> Option<T> {
    if source.bool() {
        Some(value(source))
    } else {
        None
    }
}

pub(super) fn now(source: &mut Source) -> Now {
    let time = MonotonicTime::from_elapsed(duration(source));
    Now::new(time, maybe(source, |source| Timestamp::new(source.u64())))
}
