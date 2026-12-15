// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The objects of a response that carries only events, which the harness walks without the
//! core's parser: common times of occurrence, and headers of events with a two-byte count and
//! index

use std::collections::{BTreeSet, HashMap};

/// The group of a common time of occurrence
const CTO: u8 = 51;

/// The qualifier of a CTO: a one-byte count
const COUNT8: u8 = 0x07;

/// The qualifier of an event header: a two-byte count, and a two-byte index before each object
const COUNT_AND_PREFIX16: u8 = 0x28;

/// The variations each outstation's events may be sent in, from the updates that created them:
/// for each event group and index, the variations its points' configuration and the times of
/// their values call for
#[derive(Default)]
pub(crate) struct Variations(HashMap<(u8, u16), BTreeSet<u8>>);

impl Variations {
    /// An event of `group` at `index` was created, to be sent in `variation` by default
    pub(crate) fn created(&mut self, group: u8, index: u16, variation: u8) {
        self.0.entry((group, index)).or_default().insert(variation);
    }

    /// Walk `objects`, which only events and their common times of occurrence make up. ORACLE:
    /// they're CTOs and event headers with a two-byte count and index, in the sizes of their
    /// variations, which fill the fragment; an event with relative time follows a CTO; and each
    /// event is in a variation that an event created at its group and index calls for
    pub(crate) fn check_events(&self, mut objects: &[u8]) {
        let mut cto = false;
        while !objects.is_empty() {
            let (header, rest) = objects
                .split_first_chunk::<3>()
                .expect("an object header cut short in a response of events");
            let [group, variation, qualifier] = *header;
            if group == CTO {
                assert!(
                    matches!(variation, 1 | 2) && qualifier == COUNT8,
                    "a common time of occurrence g51v{variation} with qualifier {qualifier:#04x}"
                );
                assert_eq!(
                    rest.first(),
                    Some(&1),
                    "the count of a common time of occurrence"
                );
                objects = rest
                    .get(1 + 6..)
                    .expect("a common time of occurrence cut short");
                cto = true;
                continue;
            }
            let size = event_size(group, variation)
                .unwrap_or_else(|| panic!("a response of events with g{group}v{variation}"));
            assert_eq!(
                qualifier, COUNT_AND_PREFIX16,
                "the qualifier of an event header g{group}v{variation}"
            );
            if relative_time(group, variation) {
                assert!(
                    cto,
                    "g{group}v{variation} with no common time of occurrence before it"
                );
            }
            let (count, mut rest) = rest
                .split_first_chunk::<2>()
                .expect("an event header's count cut short");
            let count = u16::from_le_bytes(*count);
            assert_ne!(
                count, 0,
                "an event header g{group}v{variation} with no events"
            );
            for _ in 0..count {
                let (index, after) = rest
                    .split_first_chunk::<2>()
                    .expect("an event's index cut short");
                let index = u16::from_le_bytes(*index);
                rest = after.get(size..).expect("an event cut short");
                self.check_variation(group, variation, index);
            }
            objects = rest;
        }
    }

    fn check_variation(&self, group: u8, variation: u8, index: u16) {
        let expected = self.0.get(&(group, index));
        assert!(
            expected.is_some_and(|x| x.contains(&variation)),
            "an event g{group}v{variation} at index {index}, created to be sent in {expected:?}"
        );
    }
}

/// The size of an event of `group` and `variation`, after its index, if it's an event the
/// outstation has
fn event_size(group: u8, variation: u8) -> Option<usize> {
    let size = match (group, variation) {
        // binary, double-bit and output status: flags, an absolute time, a relative time
        (2 | 4, 1) | (11, 1) => 1,
        (2 | 4, 2) | (11, 2) => 7,
        (2 | 4, 3) => 3,
        // counters and frozen counters: 32 or 16 bits with flags, then with time
        (22 | 23, 1) => 5,
        (22 | 23, 2) => 3,
        (22 | 23, 5) => 11,
        (22 | 23, 6) => 9,
        // analog inputs and output status: 32, 16 bits, with time, then float and double
        (32 | 42, 1) => 5,
        (32 | 42, 2) => 3,
        (32 | 42, 3) => 11,
        (32 | 42, 4) => 9,
        (32 | 42, 5) => 5,
        (32 | 42, 6) => 9,
        (32 | 42, 7) => 11,
        (32 | 42, 8) => 15,
        (111, length) => usize::from(length),
        _ => return None,
    };
    Some(size)
}

/// Whether events of `group` and `variation` have a time relative to a CTO
fn relative_time(group: u8, variation: u8) -> bool {
    matches!((group, variation), (2 | 4, 3))
}
