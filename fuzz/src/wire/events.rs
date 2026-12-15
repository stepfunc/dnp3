// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Events on the wire, without the core's parser: the objects of a response that carries only
//! events, common times of occurrence (CTOs) and headers of events with an index before each,
//! and the READs whose answers carry nothing else

/// The group of a common time of occurrence
const CTO: u8 = 51;

/// The group of the class data objects, whose variations 2 to 4 are classes 1 to 3
const CLASS: u8 = 60;

/// The bytes of a time, in milliseconds since the epoch
const TIME_LENGTH: usize = 6;

/// The flags bit of a value the variation can't represent
const OVER_RANGE: u8 = 0x20;

/// An event in a response, as its bytes give it
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EventObject {
    pub(crate) group: u8,
    pub(crate) variation: u8,
    pub(crate) index: u16,
    pub(crate) time: EventTime,
    pub(crate) value: EventValue,
}

/// The time an event carries, in milliseconds since the epoch
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum EventTime {
    None,
    Absolute(u64),
    /// a time relative to the last CTO before it, whose variation is `cto`, added to the CTO's
    Relative {
        cto: u8,
        time: u64,
    },
}

/// What an event carries besides its index and time
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EventValue {
    /// the flags of a binary input, a double-bit input or an output status, with its state in
    /// their top bits
    State(u8),
    /// a counter, 32 or 16 bits
    Count {
        flags: u8,
        value: u32,
    },
    /// an analog value in an integer variation, 32 or 16 bits
    Integer {
        flags: u8,
        value: i32,
    },
    /// an analog value in single precision, by its bits, every NaN as one
    Single {
        flags: u8,
        bits: u32,
    },
    /// an analog value in double precision, by its bits
    Double {
        flags: u8,
        bits: u64,
    },
    Octets(Vec<u8>),
}

/// How the events of a variation carry their value
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Payload {
    State,
    Count32,
    Count16,
    Int32,
    Int16,
    Single,
    Double,
    /// as many bytes as the variation says
    Octets,
}

/// How the events of a variation carry their time
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum TimeForm {
    None,
    /// in their last six bytes
    Absolute,
    /// in their last two bytes, after the last CTO before them
    Relative,
}

/// Walk `objects`, which only events and their CTOs make up, handing each event to `each`, and
/// return how many there are. ORACLE: they're CTOs and event headers, with the qualifiers the
/// standard allows for them, in the sizes of their variations, which fill the fragment; a CTO
/// has a count of one; an event with relative time follows a CTO, and its time is relative to
/// the last one before it
pub(crate) fn walk_events<F: FnMut(EventObject)>(mut objects: &[u8], mut each: F) -> usize {
    // the variation and time of the last CTO
    let mut cto: Option<(u8, u64)> = None;
    let mut events = 0;
    while !objects.is_empty() {
        let (header, rest) = objects
            .split_first_chunk::<3>()
            .expect("an object header cut short in a response of events");
        let [group, variation, qualifier] = *header;
        if group == CTO {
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
            objects = rest;
            continue;
        }
        let (payload, form) = layout(group, variation)
            .unwrap_or_else(|| panic!("a response of events with g{group}v{variation}"));
        let size = payload.size(variation) + form.size();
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
                value: payload.decode(object),
            });
            events += 1;
            rest = after;
        }
        objects = rest;
    }
    events
}

/// Whether a READ of `objects` asks only for events, so its response carries nothing else: each
/// header is class 1, 2 or 3, or all the events of a group the walker knows in their default
/// variation, with all objects or a count
pub(crate) fn reads_only_events(mut objects: &[u8]) -> bool {
    while let Some((&[group, variation, qualifier], rest)) = objects.split_first_chunk::<3>() {
        let events = match group {
            CLASS => matches!(variation, 2..=4),
            group => variation == 0 && layout(group, 1).is_some(),
        };
        let range = match qualifier {
            ALL => 0,
            COUNT8 => 1,
            COUNT16 => 2,
            _ => return false,
        };
        match rest.get(range..) {
            Some(rest) if events => objects = rest,
            _ => return false,
        }
    }
    objects.is_empty()
}

/// The qualifier of all objects
const ALL: u8 = 0x06;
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

/// The `N` bytes after the flags of an object
fn after_flags<const N: usize>(object: &[u8]) -> [u8; N] {
    *object[1..]
        .first_chunk::<N>()
        .expect("an object with a value")
}

/// The time in six bytes
fn time_of(bytes: &[u8; TIME_LENGTH]) -> u64 {
    let mut time = [0; 8];
    time[..TIME_LENGTH].copy_from_slice(bytes);
    u64::from_le_bytes(time)
}

/// How the events of `group` and `variation` carry their value and time
pub(crate) fn layout_of(group: u8, variation: u8) -> (Payload, TimeForm) {
    layout(group, variation)
        .unwrap_or_else(|| panic!("g{group}v{variation}, which isn't an event an outstation sends"))
}

/// How the events of `group` and `variation` carry their value and time, if it's an event an
/// outstation sends
fn layout(group: u8, variation: u8) -> Option<(Payload, TimeForm)> {
    use Payload::*;
    use TimeForm::{Absolute, None as Untimed, Relative};
    let layout = match (group, variation) {
        // binary, double-bit and output status: flags, an absolute time, a relative time
        (2 | 4 | 11, 1) => (State, Untimed),
        (2 | 4 | 11, 2) => (State, Absolute),
        (2 | 4, 3) => (State, Relative),
        // counters and frozen counters: 32 or 16 bits with flags, then with time
        (22 | 23, 1) => (Count32, Untimed),
        (22 | 23, 2) => (Count16, Untimed),
        (22 | 23, 5) => (Count32, Absolute),
        (22 | 23, 6) => (Count16, Absolute),
        // analog inputs and output status: 32, 16 bits, with time, then float and double
        (32 | 42, 1) => (Int32, Untimed),
        (32 | 42, 2) => (Int16, Untimed),
        (32 | 42, 3) => (Int32, Absolute),
        (32 | 42, 4) => (Int16, Absolute),
        (32 | 42, 5) => (Single, Untimed),
        (32 | 42, 6) => (Double, Untimed),
        (32 | 42, 7) => (Single, Absolute),
        (32 | 42, 8) => (Double, Absolute),
        // octet strings, as long as the variation
        (111, _) => (Octets, Untimed),
        _ => return None,
    };
    Some(layout)
}

impl Payload {
    /// The bytes it takes in an event of `variation`
    fn size(self, variation: u8) -> usize {
        match self {
            Self::State => 1,
            Self::Count16 | Self::Int16 => 3,
            Self::Count32 | Self::Int32 | Self::Single => 5,
            Self::Double => 9,
            Self::Octets => usize::from(variation),
        }
    }

    /// The value at the start of `object`, an event at least as long as the value
    fn decode(self, object: &[u8]) -> EventValue {
        if self == Self::Octets {
            return EventValue::Octets(object.to_vec());
        }
        let flags = object[0];
        match self {
            Self::State => EventValue::State(flags),
            Self::Count32 => EventValue::Count {
                flags,
                value: u32::from_le_bytes(after_flags(object)),
            },
            Self::Count16 => EventValue::Count {
                flags,
                value: u16::from_le_bytes(after_flags(object)).into(),
            },
            Self::Int32 => EventValue::Integer {
                flags,
                value: i32::from_le_bytes(after_flags(object)),
            },
            Self::Int16 => EventValue::Integer {
                flags,
                value: i16::from_le_bytes(after_flags(object)).into(),
            },
            Self::Single => EventValue::single(flags, f32::from_le_bytes(after_flags(object))),
            Self::Double => EventValue::Double {
                flags,
                bits: u64::from_le_bytes(after_flags(object)),
            },
            Self::Octets => unreachable!("octets have no flags"),
        }
    }

    /// The value a counter with `flags` has in this variation, as the docs of the conversion
    /// say: its low 16 bits in a 16-bit one
    pub(crate) fn count(self, flags: u8, value: u32) -> EventValue {
        let value = match self {
            Self::Count32 => value,
            Self::Count16 => value & 0xFFFF,
            other => panic!("a counter in {other:?}"),
        };
        EventValue::Count { flags, value }
    }

    /// The value an analog value with `flags` has in this variation, as the docs of the
    /// conversions say: to an integer, NaN is 0 and values past the range clamp, both with
    /// OVER_RANGE, and the rest truncate toward zero; to single precision, finite values past
    /// its range clamp with OVER_RANGE, and the rest round to the nearest, NaN and the
    /// infinities kept
    pub(crate) fn analog(self, flags: u8, value: f64) -> EventValue {
        let over = flags | OVER_RANGE;
        let integer = |min: i32, max: i32| {
            let (flags, value) = if value.is_nan() {
                (over, 0)
            } else if value < f64::from(min) {
                (over, min)
            } else if value > f64::from(max) {
                (over, max)
            } else {
                // within the range, so exact
                (flags, value.trunc() as i32)
            };
            EventValue::Integer { flags, value }
        };
        match self {
            Self::Int32 => integer(i32::MIN, i32::MAX),
            Self::Int16 => integer(i16::MIN.into(), i16::MAX.into()),
            Self::Single if value.is_finite() && value < f64::from(f32::MIN) => {
                EventValue::single(over, f32::MIN)
            }
            Self::Single if value.is_finite() && value > f64::from(f32::MAX) => {
                EventValue::single(over, f32::MAX)
            }
            Self::Single => EventValue::single(flags, value as f32),
            Self::Double => EventValue::Double {
                flags,
                bits: value.to_bits(),
            },
            other => panic!("an analog value in {other:?}"),
        }
    }
}

impl EventValue {
    /// A value in single precision, every NaN as one: the conversion from double precision
    /// leaves a NaN's payload to the platform
    fn single(flags: u8, value: f32) -> Self {
        let value = if value.is_nan() { f32::NAN } else { value };
        Self::Single {
            flags,
            bits: value.to_bits(),
        }
    }
}

impl TimeForm {
    /// The bytes the time takes
    fn size(self) -> usize {
        match self {
            Self::None => 0,
            Self::Absolute => TIME_LENGTH,
            Self::Relative => 2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A g2v3 event of `index` with `flags`, at `offset` after its CTO, in a header of one
    fn relative(index: u8, flags: u8, offset: u16) -> Vec<u8> {
        let [low, high] = offset.to_le_bytes();
        vec![2, 3, COUNT_AND_PREFIX8, 1, index, flags, low, high]
    }

    /// A CTO of `variation` at `time`
    fn cto(variation: u8, time: u64) -> Vec<u8> {
        let mut bytes = vec![CTO, variation, COUNT8, 1];
        bytes.extend_from_slice(&time.to_le_bytes()[..TIME_LENGTH]);
        bytes
    }

    fn walk(objects: &[u8]) -> Vec<EventObject> {
        let mut events = Vec::new();
        let count = walk_events(objects, |x| events.push(x));
        assert_eq!(count, events.len());
        events
    }

    /// TB2018-001 adds a relative time to the most recent CTO before it in the fragment, and
    /// allows several CTOs in one: a header without time between a CTO and the relative times
    /// that use it changes nothing, and a later CTO is the base of what follows it. Catches a
    /// walker that wants a relative-time header right after its CTO, or keeps a fragment's
    /// first CTO
    #[test]
    fn a_relative_time_is_added_to_the_last_cto_before_it_whatever_lies_between() {
        let untimed = [2, 1, COUNT_AND_PREFIX8, 1, 7, 0x81];
        let objects = [
            cto(1, 1000),
            untimed.to_vec(),
            relative(3, 0x01, 5),
            cto(2, 2000),
            relative(4, 0x81, 6),
        ]
        .concat();
        let events = walk(&objects);
        let times: Vec<_> = events.iter().map(|x| (x.index, x.time)).collect();
        assert_eq!(
            times,
            [
                (7, EventTime::None),
                (3, EventTime::Relative { cto: 1, time: 1005 }),
                (4, EventTime::Relative { cto: 2, time: 2006 }),
            ]
        );
        assert_eq!(events[2].value, EventValue::State(0x81));
    }

    /// Catches a check of what a READ asks for that lets the static class, a variation other
    /// than the default, a range or a cut header through
    #[test]
    fn only_reads_of_event_classes_and_default_event_variations_ask_only_for_events() {
        assert!(reads_only_events(&[]));
        assert!(reads_only_events(&[
            60, 2, ALL, 60, 4, COUNT8, 5, 2, 0, ALL
        ]));
        assert!(reads_only_events(&[32, 0, COUNT16, 1, 0]));
        assert!(!reads_only_events(&[60, 1, ALL]));
        assert!(!reads_only_events(&[60, 2, ALL, 2, 1, ALL]));
        assert!(!reads_only_events(&[1, 0, ALL]));
        assert!(!reads_only_events(&[60, 2, 0x00, 0, 0]));
        assert!(!reads_only_events(&[60, 2, COUNT8]));
        assert!(!reads_only_events(&[60, 2]));
    }
}
