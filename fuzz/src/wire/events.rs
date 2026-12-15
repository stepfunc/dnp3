// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The objects of a response that carries only events, walked without the core's parser: common
//! times of occurrence (CTOs) and headers of events with an index before each

/// The group of a common time of occurrence
const CTO: u8 = 51;

/// The bytes of a time, in milliseconds since the epoch
const TIME_LENGTH: usize = 6;

/// An event in a response, as its bytes give it
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct EventObject {
    pub(crate) group: u8,
    pub(crate) variation: u8,
    pub(crate) index: u16,
    pub(crate) time: EventTime,
}

/// The time an event carries, in milliseconds since the epoch
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum EventTime {
    None,
    Absolute(u64),
    /// a time relative to the CTO before it, whose variation is `cto`, added to the CTO's
    Relative {
        cto: u8,
        time: u64,
    },
}

/// How the events of a variation carry their time
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum TimeForm {
    None,
    /// in their last six bytes
    Absolute,
    /// in their last two bytes, after the CTO before their header
    Relative,
}

/// Walk `objects`, which only events and their CTOs make up, handing each event to `each`, and
/// return how many there are. ORACLE: they're CTOs and event headers, with the qualifiers the
/// standard allows for them, in the sizes of their variations, which fill the fragment; a CTO
/// has a count of one, and a header of events with relative time follows it at once; such
/// events follow a CTO
pub(crate) fn walk_events<F: FnMut(EventObject)>(mut objects: &[u8], mut each: F) -> usize {
    // the variation and time of the last CTO, and whether no header has followed it yet
    let mut cto: Option<(u8, u64)> = None;
    let mut cto_pending = false;
    let mut events = 0;
    while !objects.is_empty() {
        let (header, rest) = objects
            .split_first_chunk::<3>()
            .expect("an object header cut short in a response of events");
        let [group, variation, qualifier] = *header;
        if group == CTO {
            assert!(
                !cto_pending,
                "a common time of occurrence that no header of events follows"
            );
            assert!(
                matches!(variation, 1 | 2),
                "a common time of occurrence g51v{variation}"
            );
            let (count, rest) = count(qualifier, false, rest).unwrap_or_else(|| {
                panic!("a common time of occurrence with qualifier {qualifier:#04x}")
            });
            assert_eq!(count, 1, "the count of a common time of occurrence");
            let (time, rest) = rest
                .split_first_chunk::<TIME_LENGTH>()
                .expect("a common time of occurrence cut short");
            cto = Some((variation, time_of(time)));
            cto_pending = true;
            objects = rest;
            continue;
        }
        let (size, form) = layout(group, variation)
            .unwrap_or_else(|| panic!("a response of events with g{group}v{variation}"));
        assert!(
            !cto_pending || form == TimeForm::Relative,
            "a common time of occurrence before g{group}v{variation}, which has no relative time"
        );
        cto_pending = false;
        let (count, mut rest) = count(qualifier, true, rest).unwrap_or_else(|| {
            panic!("an event header g{group}v{variation} with qualifier {qualifier:#04x}")
        });
        assert_ne!(
            count, 0,
            "an event header g{group}v{variation} with no events"
        );
        let wide = qualifier == COUNT_AND_PREFIX16;
        for _ in 0..count {
            let (index, after) = index(wide, rest).expect("an event's index cut short");
            let (object, after) = after.split_at_checked(size).expect("an event cut short");
            let time = match form {
                TimeForm::None => EventTime::None,
                TimeForm::Absolute => EventTime::Absolute(time_of(last(object))),
                TimeForm::Relative => {
                    let (cto, base) = cto.unwrap_or_else(|| {
                        panic!("g{group}v{variation} with no common time of occurrence before it")
                    });
                    let offset = u16::from_le_bytes(*last::<2>(object));
                    EventTime::Relative {
                        cto,
                        time: base + u64::from(offset),
                    }
                }
            };
            each(EventObject {
                group,
                variation,
                index,
                time,
            });
            events += 1;
            rest = after;
        }
        objects = rest;
    }
    assert!(
        !cto_pending,
        "a common time of occurrence that no header of events follows"
    );
    events
}

/// The qualifier of a one-byte count, and of a one-byte count with a one-byte index before each
/// object
const COUNT8: u8 = 0x07;
const COUNT_AND_PREFIX8: u8 = 0x17;
/// The qualifier of a two-byte count, and of a two-byte count with a two-byte index before each
/// object
const COUNT16: u8 = 0x08;
const COUNT_AND_PREFIX16: u8 = 0x28;

/// The count after a header with `qualifier`, one with an index before each object if `prefixed`,
/// and what follows it, unless the qualifier isn't one of those or the count is cut short
fn count(qualifier: u8, prefixed: bool, rest: &[u8]) -> Option<(u16, &[u8])> {
    let wide = match (qualifier, prefixed) {
        (COUNT8, false) | (COUNT_AND_PREFIX8, true) => false,
        (COUNT16, false) | (COUNT_AND_PREFIX16, true) => true,
        _ => return None,
    };
    index(wide, rest)
}

/// A one-byte, or if `wide` a two-byte, number at the start of `bytes`, and what follows it
fn index(wide: bool, bytes: &[u8]) -> Option<(u16, &[u8])> {
    if wide {
        let (value, rest) = bytes.split_first_chunk::<2>()?;
        Some((u16::from_le_bytes(*value), rest))
    } else {
        let (value, rest) = bytes.split_first()?;
        Some((u16::from(*value), rest))
    }
}

/// The last `N` bytes of an object at least that long
fn last<const N: usize>(object: &[u8]) -> &[u8; N] {
    object
        .split_last_chunk::<N>()
        .expect("an object with a time")
        .1
}

/// The time in six bytes
fn time_of(bytes: &[u8; TIME_LENGTH]) -> u64 {
    let mut time = [0; 8];
    time[..TIME_LENGTH].copy_from_slice(bytes);
    u64::from_le_bytes(time)
}

/// How the events of `group` and `variation` carry their time
pub(crate) fn time_form(group: u8, variation: u8) -> TimeForm {
    layout(group, variation).map_or(TimeForm::None, |x| x.1)
}

/// The size of an event of `group` and `variation`, after its index, and how it carries its
/// time, if it's an event an outstation sends
fn layout(group: u8, variation: u8) -> Option<(usize, TimeForm)> {
    use TimeForm::{Absolute, None as Untimed, Relative};
    let layout = match (group, variation) {
        // binary, double-bit and output status: flags, an absolute time, a relative time
        (2 | 4, 1) | (11, 1) => (1, Untimed),
        (2 | 4, 2) | (11, 2) => (7, Absolute),
        (2 | 4, 3) => (3, Relative),
        // counters and frozen counters: 32 or 16 bits with flags, then with time
        (22 | 23, 1) => (5, Untimed),
        (22 | 23, 2) => (3, Untimed),
        (22 | 23, 5) => (11, Absolute),
        (22 | 23, 6) => (9, Absolute),
        // analog inputs and output status: 32, 16 bits, with time, then float and double
        (32 | 42, 1) => (5, Untimed),
        (32 | 42, 2) => (3, Untimed),
        (32 | 42, 3) => (11, Absolute),
        (32 | 42, 4) => (9, Absolute),
        (32 | 42, 5) => (5, Untimed),
        (32 | 42, 6) => (9, Untimed),
        (32 | 42, 7) => (11, Absolute),
        (32 | 42, 8) => (15, Absolute),
        (111, length) => (usize::from(length), Untimed),
        _ => return None,
    };
    Some(layout)
}
