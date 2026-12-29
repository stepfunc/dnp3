// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The event buffer against a model
//!
//! `behaves_like_a_list_with_per_class_limits` checks the buffer against a list of records in
//! insertion order, each with its type, class and state (unselected, selected or written), and
//! per-class limits that evict the oldest record of the class, whatever its type and state. After
//! every generated op, the buffer's queues must be consistent, its class and type counts and
//! unwritten counts and classes must match the model's, and so must the op's result: an insert's id, its eviction
//! (`Overflow { created, discarded }`) or `ClassMaxIsZero`; selection counts; the written count,
//! progress and bytes; the cleared ids in order and the class counts a clear returns; discard
//! counts; and the overflow a published response reports. A write removes each selected record
//! that doesn't fit before any other is written, and goes on. An overflow lasts until a response
//! published after the last eviction reports it and no class is full. A final reset, select, write and clear must leave both empty.
//!
//! The oracle is independent: the model writes the bytes itself, a header for each run of one
//! group and variation and then a 2-byte index and the data for each event, with a timestamp
//! whose bytes all differ, and shares nothing with `EventWriter`.
//!
//! The generator uses per-class limits of 0..6, up to 96 ops over the 8 types (so the types
//! compete for their class's space), any index, class reads with a limit of 0..4 or none, type
//! reads in the default or a specific variation, and cursors of 0..48 bytes or 4096. It is built
//! to reach: eviction of an unselected, a selected and a written record, of the new record's type
//! or another, with the records of the other classes left alone, and while overflown; a class
//! with no room; selects cut by a limit, including 0; writes that remove one or several records,
//! followed by written ones or not, and by a partial write or not, leaving an overflow with no
//! class full that a publication reports and ends, or with a class still full; partial writes, in a header and at a new header, and writes resuming after them;
//! clears and discards with other records in flight; a reported overflow persisting while
//! another class is full and ending after a clear, a discard or a write, and an unreported one outlasting
//! them; every class full at once (which uses every
//! slot) before an insert evicts; and a reset of selected or written records
//! followed by a discard. A new header of the same group in another variation comes up in only
//! some runs, so a fixed trace through the model below covers it. Another one pins the ids an
//! insert returns when every class is full.
//!
//! Not generated: CTO variations (g2v3, g4v3), events without time, octet strings of other
//! lengths (see `fragment_tests.rs`, `tests/event_time.rs` and `writer.rs`), and a header count
//! past `u16::MAX`.

use proptest::prelude::*;
use scursor::WriteCursor;

use crate::app::EventClasses;
use crate::app::measurement::*;
use crate::outstation::database::config::*;
use crate::outstation::database::details::WriteProgress;
use crate::outstation::database::read::EventTarget;
use crate::outstation::database::variations::*;
use crate::outstation::database::{EventBufferConfig, EventClass};
use crate::outstation::read_log::Tracing;
use crate::outstation::{ClassCount, PointType};
use crate::util::test_support::remove_at;

use super::buffer::{EventBuffer, InsertError};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Kind {
    Binary,
    DoubleBitBinary,
    BinaryOutputStatus,
    Counter,
    FrozenCounter,
    Analog,
    AnalogOutputStatus,
    OctetString,
}

const KINDS: [Kind; 8] = [
    Kind::Binary,
    Kind::DoubleBitBinary,
    Kind::BinaryOutputStatus,
    Kind::Counter,
    Kind::FrozenCounter,
    Kind::Analog,
    Kind::AnalogOutputStatus,
    Kind::OctetString,
];

const CLASSES: [EventClass; 3] = [EventClass::Class1, EventClass::Class2, EventClass::Class3];

// the time of every event, distinct in each byte
const TIMESTAMP: u64 = 0x0000_0605_0403_0201;

fn octet_string() -> OctetString {
    OctetString::new(&[0xAA, 0xBB]).unwrap()
}

impl Kind {
    /// the group, variation and data of an event of this type, written independently of the
    /// outstation's encoder, with the default variation or the specific one from `header`
    fn encoding(self, specific: bool) -> (u8, u8, Vec<u8>) {
        const VALUE: [u8; 5] = [0x01, 7, 0, 0, 0];
        let (group, default, other, mut data) = match self {
            Kind::Binary => (2, 1, 2, vec![0x81]),
            Kind::DoubleBitBinary => (4, 1, 2, vec![0x81]),
            Kind::BinaryOutputStatus => (11, 1, 2, vec![0x81]),
            Kind::Counter => (22, 1, 5, VALUE.to_vec()),
            Kind::FrozenCounter => (23, 1, 5, VALUE.to_vec()),
            Kind::Analog => (32, 1, 3, VALUE.to_vec()),
            Kind::AnalogOutputStatus => (42, 1, 3, VALUE.to_vec()),
            // the variation is the length, and a READ can't choose another
            Kind::OctetString => return (111, 2, vec![0xAA, 0xBB]),
        };
        if specific {
            // each specific variation adds the 48-bit time
            data.extend_from_slice(&TIMESTAMP.to_le_bytes()[..6]);
            (group, other, data)
        } else {
            (group, default, data)
        }
    }

    fn insert(
        self,
        buffer: &mut EventBuffer,
        index: u16,
        class: EventClass,
    ) -> Result<u64, InsertError> {
        let time = Time::synchronized(TIMESTAMP);
        match self {
            Kind::Binary => buffer.insert(
                index,
                class,
                &BinaryInput::new(true, Flags::ONLINE, time),
                EventBinaryInputVariation::Group2Var1,
            ),
            Kind::DoubleBitBinary => buffer.insert(
                index,
                class,
                &DoubleBitBinaryInput::new(DoubleBit::DeterminedOn, Flags::ONLINE, time),
                EventDoubleBitBinaryInputVariation::Group4Var1,
            ),
            Kind::BinaryOutputStatus => buffer.insert(
                index,
                class,
                &BinaryOutputStatus::new(true, Flags::ONLINE, time),
                EventBinaryOutputStatusVariation::Group11Var1,
            ),
            Kind::Counter => buffer.insert(
                index,
                class,
                &Counter::new(7, Flags::ONLINE, time),
                EventCounterVariation::Group22Var1,
            ),
            Kind::FrozenCounter => buffer.insert(
                index,
                class,
                &FrozenCounter::new(7, Flags::ONLINE, time),
                EventFrozenCounterVariation::Group23Var1,
            ),
            Kind::Analog => buffer.insert(
                index,
                class,
                &AnalogInput::new(7.0, Flags::ONLINE, time),
                EventAnalogInputVariation::Group32Var1,
            ),
            Kind::AnalogOutputStatus => buffer.insert(
                index,
                class,
                &AnalogOutputStatus::new(7.0, Flags::ONLINE, time),
                EventAnalogOutputStatusVariation::Group42Var1,
            ),
            Kind::OctetString => {
                buffer.insert(index, class, &octet_string(), EventOctetStringVariation)
            }
        }
    }

    /// a READ of this type, in the default variation or a specific one
    fn target(self, specific: bool) -> EventTarget {
        match self {
            Kind::Binary => {
                EventTarget::Binary(specific.then_some(EventBinaryInputVariation::Group2Var2))
            }
            Kind::DoubleBitBinary => EventTarget::DoubleBitBinary(
                specific.then_some(EventDoubleBitBinaryInputVariation::Group4Var2),
            ),
            Kind::BinaryOutputStatus => EventTarget::BinaryOutputStatus(
                specific.then_some(EventBinaryOutputStatusVariation::Group11Var2),
            ),
            Kind::Counter => {
                EventTarget::Counter(specific.then_some(EventCounterVariation::Group22Var5))
            }
            Kind::FrozenCounter => EventTarget::FrozenCounter(
                specific.then_some(EventFrozenCounterVariation::Group23Var5),
            ),
            Kind::Analog => {
                EventTarget::Analog(specific.then_some(EventAnalogInputVariation::Group32Var3))
            }
            Kind::AnalogOutputStatus => EventTarget::AnalogOutputStatus(
                specific.then_some(EventAnalogOutputStatusVariation::Group42Var3),
            ),
            Kind::OctetString => EventTarget::OctetString,
        }
    }

    fn point_type(self) -> PointType {
        match self {
            Kind::Binary => PointType::BinaryInput,
            Kind::DoubleBitBinary => PointType::DoubleBitBinaryInput,
            Kind::BinaryOutputStatus => PointType::BinaryOutputStatus,
            Kind::Counter => PointType::Counter,
            Kind::FrozenCounter => PointType::FrozenCounter,
            Kind::Analog => PointType::AnalogInput,
            Kind::AnalogOutputStatus => PointType::AnalogOutputStatus,
            Kind::OctetString => PointType::OctetString,
        }
    }
}

fn max(config: &EventBufferConfig, class: EventClass) -> usize {
    usize::from(match class {
        EventClass::Class1 => config.max_class_1,
        EventClass::Class2 => config.max_class_2,
        EventClass::Class3 => config.max_class_3,
    })
}

fn class_count_mut(count: &mut ClassCount, class: EventClass) -> &mut usize {
    match class {
        EventClass::Class1 => &mut count.num_class_1,
        EventClass::Class2 => &mut count.num_class_2,
        EventClass::Class3 => &mut count.num_class_3,
    }
}

fn matches(classes: EventClasses, class: EventClass) -> bool {
    match class {
        EventClass::Class1 => classes.class1,
        EventClass::Class2 => classes.class2,
        EventClass::Class3 => classes.class3,
    }
}

/// write the selected events into a cursor of `size` bytes, returning the result and the bytes
fn write_bytes(buffer: &mut EventBuffer, size: usize) -> ((usize, WriteProgress), Vec<u8>) {
    let mut backing = vec![0u8; size];
    let mut cursor = WriteCursor::new(backing.as_mut_slice());
    let result = buffer.write_events::<Tracing>(&mut cursor);
    (result, cursor.written().to_vec())
}

/// write the selected events into a cursor of `size` bytes
fn write(buffer: &mut EventBuffer, size: usize) -> (usize, WriteProgress) {
    write_bytes(buffer, size).0
}

/// clear the written events, returning their ids in order
fn clear(buffer: &mut EventBuffer) -> Vec<u64> {
    let mut ids = Vec::new();
    let remaining = buffer.clear_written(|id| ids.push(id));
    assert_eq!(remaining.classes(), buffer.class_count());
    ids
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum State {
    Unselected,
    Selected,
    Written,
}

#[derive(Debug)]
struct Record {
    id: u64,
    index: u16,
    kind: Kind,
    class: EventClass,
    state: State,
    // the specific variation from the READ that selected it, rather than the default
    specific: bool,
}

/// the buffer must behave like a list of records with per-class limits, in insertion order
struct Model {
    config: EventBufferConfig,
    records: Vec<Record>,
    // an event was evicted since the last published response
    evicted: bool,
    // a response has reported an overflow, and a class has been full ever since
    still_full: bool,
    next: u64,
}

impl Model {
    fn new(config: EventBufferConfig) -> Self {
        Self {
            config,
            records: Vec::new(),
            evicted: false,
            still_full: false,
            next: 0,
        }
    }

    fn count(&self, class: EventClass) -> usize {
        self.records.iter().filter(|r| r.class == class).count()
    }

    fn is_any_full(&self) -> bool {
        CLASSES.iter().any(|class| {
            let max = max(&self.config, *class);
            max > 0 && self.count(*class) >= max
        })
    }

    fn insert(&mut self, kind: Kind, index: u16, class: EventClass) -> Result<u64, InsertError> {
        let max = max(&self.config, class);
        if max == 0 {
            return Err(InsertError::ClassMaxIsZero);
        }

        let id = self.next;
        self.next = self.next.wrapping_add(1);

        let result = if self.count(class) == max {
            let position = self.records.iter().position(|r| r.class == class).unwrap();
            let discarded = remove_at(&mut self.records, position);
            self.evicted = true;
            Err(InsertError::Overflow {
                created: id,
                discarded: discarded.id,
            })
        } else {
            Ok(id)
        };

        self.records.push(Record {
            id,
            index,
            kind,
            class,
            state: State::Unselected,
            specific: false,
        });
        result
    }

    /// select the matching unselected records, oldest first, up to the limit, returning how many
    fn select<F>(&mut self, limit: Option<usize>, specific: bool, matches: F) -> usize
    where
        F: Fn(&Record) -> bool,
    {
        let limit = limit.unwrap_or(usize::MAX);
        let mut count: usize = 0;
        for record in self
            .records
            .iter_mut()
            .filter(|r| r.state == State::Unselected && matches(r))
            .take(limit)
        {
            record.state = State::Selected;
            record.specific = specific;
            count = count.saturating_add(1);
        }
        count
    }

    /// write the selected records in order while they fit in `capacity` bytes, returning the
    /// expected result and bytes: a header (group, variation, qualifier 0x28 and a 2-byte count)
    /// for each run of the same group and variation, then a 2-byte index and data per event. A
    /// record that doesn't fit before any other is written is removed, like a discard.
    fn write(&mut self, capacity: usize) -> ((usize, WriteProgress), Vec<u8>) {
        let mut dropped = Vec::new();
        let result = self.write_selected(capacity, &mut dropped);
        self.records.retain(|r| !dropped.contains(&r.id));
        self.update_overflow();
        result
    }

    #[expect(
        clippy::arithmetic_side_effects,
        reason = "the model adds up a few small sizes"
    )]
    fn write_selected(
        &mut self,
        capacity: usize,
        dropped: &mut Vec<u64>,
    ) -> ((usize, WriteProgress), Vec<u8>) {
        let mut bytes: Vec<u8> = Vec::new();
        // the group, variation, count position and count of the current header
        let mut header: Option<(u8, u8, usize, u16)> = None;
        let mut count: usize = 0;
        for record in self
            .records
            .iter_mut()
            .filter(|r| r.state == State::Selected)
        {
            let (group, variation, data) = record.kind.encoding(record.specific);
            let header_size = match header {
                Some((g, v, _, _)) if (g, v) == (group, variation) => 0,
                _ => 5,
            };
            if bytes.len() + header_size + 2 + data.len() > capacity {
                if count > 0 {
                    return ((count, WriteProgress::Partial), bytes);
                }
                dropped.push(record.id);
                continue;
            }

            let (position, num) = match header {
                Some((_, _, position, num)) if header_size == 0 => (position, num + 1),
                _ => {
                    bytes.extend([group, variation, 0x28]);
                    let position = bytes.len();
                    bytes.extend([0, 0]);
                    (position, 1)
                }
            };
            for (dest, src) in bytes[position..position + 2]
                .iter_mut()
                .zip(num.to_le_bytes())
            {
                *dest = src;
            }
            header = Some((group, variation, position, num));

            bytes.extend(record.index.to_le_bytes());
            bytes.extend(data);
            record.state = State::Written;
            count += 1;
        }
        ((count, WriteProgress::Complete), bytes)
    }

    fn clear_written(&mut self) -> Vec<u64> {
        let cleared = self
            .records
            .iter()
            .filter(|r| r.state == State::Written)
            .map(|r| r.id)
            .collect();
        self.records.retain(|r| r.state != State::Written);
        self.update_overflow();
        cleared
    }

    fn discard(&mut self, classes: EventClasses) -> ClassCount {
        let mut count = ClassCount::default();
        self.records.retain(|r| {
            let discard = r.state == State::Unselected && matches(classes, r.class);
            if discard {
                let value = class_count_mut(&mut count, r.class);
                *value = value.saturating_add(1);
            }
            !discard
        });
        self.update_overflow();
        count
    }

    /// the overflow a published response reports
    fn report_overflow(&mut self) -> bool {
        let overflown = self.evicted || self.still_full;
        self.evicted = false;
        self.still_full = overflown && self.is_any_full();
        overflown
    }

    /// after records are removed
    fn update_overflow(&mut self) {
        self.still_full = self.still_full && self.is_any_full();
    }

    fn reset(&mut self) {
        for record in self.records.iter_mut() {
            record.state = State::Unselected;
        }
    }

    fn unwritten_classes(&self) -> EventClasses {
        let unwritten = |class| {
            self.records
                .iter()
                .any(|r| r.state != State::Written && r.class == class)
        };
        EventClasses::new(
            unwritten(EventClass::Class1),
            unwritten(EventClass::Class2),
            unwritten(EventClass::Class3),
        )
    }

    fn class_count(&self) -> ClassCount {
        ClassCount {
            num_class_1: self.count(EventClass::Class1),
            num_class_2: self.count(EventClass::Class2),
            num_class_3: self.count(EventClass::Class3),
        }
    }

    fn check(&self, buffer: &EventBuffer) {
        assert_eq!(buffer.class_count(), self.class_count());
        assert_eq!(buffer.unwritten_classes(), self.unwritten_classes());
        for class in CLASSES {
            let is_unwritten = |r: &&Record| r.class == class && r.state != State::Written;
            let unwritten = self.records.iter().filter(is_unwritten).count();
            assert_eq!(buffer.unwritten_events(class.into()), unwritten);
        }
        let types = buffer.type_count();
        for kind in KINDS {
            let count = self.records.iter().filter(|r| r.kind == kind).count();
            assert_eq!(types.get(kind.point_type()), count, "{kind:?}");
            assert_eq!(buffer.has_events(kind.point_type()), count > 0, "{kind:?}");
        }
        buffer.check_queues();
    }

    fn apply(&mut self, buffer: &mut EventBuffer, op: Op) {
        match op {
            Op::Insert(kind, index, class) => {
                assert_eq!(
                    kind.insert(buffer, index, class),
                    self.insert(kind, index, class)
                );
            }
            Op::SelectClasses(classes) => {
                let selected = buffer.select_classes(classes);
                assert_eq!(
                    selected,
                    self.select(None, false, |r| matches(classes, r.class))
                );
            }
            Op::SelectClass(class, limit) => {
                let selected = buffer.select(EventTarget::Class(class), limit);
                assert_eq!(selected, self.select(limit, false, |r| r.class == class));
            }
            Op::SelectType(kind, specific, limit) => {
                let selected = buffer.select(kind.target(specific), limit);
                assert_eq!(selected, self.select(limit, specific, |r| r.kind == kind));
            }
            Op::Write(size) => {
                assert_eq!(write_bytes(buffer, size), self.write(size));
            }
            Op::ClearWritten => {
                assert_eq!(clear(buffer), self.clear_written());
            }
            Op::Discard(classes) => {
                assert_eq!(
                    buffer.remove_unselected_by_class(classes),
                    self.discard(classes)
                );
            }
            Op::Reset => {
                buffer.reset();
                self.reset();
            }
            Op::Publish => {
                assert_eq!(buffer.report_overflow(), self.report_overflow());
            }
        }
    }
}

#[derive(Clone, Debug)]
enum Op {
    Insert(Kind, u16, EventClass),
    // the unsolicited path
    SelectClasses(EventClasses),
    // a class READ header
    SelectClass(EventClass, Option<usize>),
    SelectType(Kind, bool, Option<usize>),
    Write(usize),
    ClearWritten,
    Discard(EventClasses),
    Reset,
    // a response published, which reports the overflow
    Publish,
}

fn kind() -> impl Strategy<Value = Kind> {
    (0usize..KINDS.len()).prop_map(|i| KINDS[i])
}

fn class() -> impl Strategy<Value = EventClass> {
    (0usize..CLASSES.len()).prop_map(|i| CLASSES[i])
}

fn classes() -> impl Strategy<Value = EventClasses> {
    (any::<bool>(), any::<bool>(), any::<bool>()).prop_map(|(a, b, c)| EventClasses::new(a, b, c))
}

fn limit() -> impl Strategy<Value = Option<usize>> {
    prop::option::of(0usize..4)
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => (kind(), any::<u16>(), class()).prop_map(|(k, i, c)| Op::Insert(k, i, c)),
        1 => classes().prop_map(Op::SelectClasses),
        2 => (class(), limit()).prop_map(|(c, l)| Op::SelectClass(c, l)),
        2 => (kind(), any::<bool>(), limit()).prop_map(|(k, s, l)| Op::SelectType(k, s, l)),
        // small cursors write part of the selection
        3 => (0usize..48).prop_map(Op::Write),
        1 => Just(Op::Write(4096)),
        2 => Just(Op::ClearWritten),
        1 => classes().prop_map(Op::Discard),
        1 => Just(Op::Reset),
        2 => Just(Op::Publish),
    ]
}

fn config() -> impl Strategy<Value = EventBufferConfig> {
    (0u16..6, 0u16..6, 0u16..6).prop_map(|(max_class_1, max_class_2, max_class_3)| {
        EventBufferConfig {
            max_class_1,
            max_class_2,
            max_class_3,
        }
    })
}

proptest! {
    #![proptest_config(crate::util::test_support::proptest_config(256))]

    #[test]
    fn behaves_like_a_list_with_per_class_limits(
        config in config(),
        ops in prop::collection::vec(op(), 0..96),
    ) {
        let mut buffer = EventBuffer::new(config);
        let mut model = Model::new(config);
        model.check(&buffer);
        for op in ops {
            model.apply(&mut buffer, op);
            model.check(&buffer);
        }

        // whatever is left is reselected and delivered after a reset, in insertion order
        for op in [
            Op::Reset,
            Op::SelectClasses(EventClasses::all()),
            Op::Write(4096),
            Op::Publish,
            Op::ClearWritten,
            Op::Publish,
        ] {
            model.apply(&mut buffer, op);
            model.check(&buffer);
        }
        assert!(model.records.is_empty());
    }
}

/// A type READ that selects one binary event in the default variation and the next one in g2v2
/// writes a new header of the same group for the second, each event with its index and the second
/// with its time, and the confirm clears both in order. The property reaches a change of variation
/// within a group in only some runs.
#[test]
fn a_type_read_changes_the_variation_within_a_group() {
    let config = EventBufferConfig::all_classes(3);
    let mut buffer = EventBuffer::new(config);
    let mut model = Model::new(config);
    model.check(&buffer);
    for op in [
        Op::Insert(Kind::Binary, 1, EventClass::Class1),
        Op::Insert(Kind::Counter, 2, EventClass::Class2),
        Op::Insert(Kind::DoubleBitBinary, 3, EventClass::Class3),
        Op::Insert(Kind::Binary, 4, EventClass::Class2),
        Op::Insert(Kind::Analog, 5, EventClass::Class1),
        // the first binary event in the default variation, then the other one in g2v2
        Op::SelectType(Kind::Binary, false, Some(1)),
        Op::SelectType(Kind::Binary, true, None),
    ] {
        model.apply(&mut buffer, op);
        model.check(&buffer);
    }

    let written = write_bytes(&mut buffer, 64);
    assert_eq!(
        written,
        (
            (2, WriteProgress::Complete),
            vec![
                // g2v1, count 1, index 1
                2, 1, 0x28, 0x01, 0x00, 0x01, 0x00, 0x81,
                // g2v2, count 1, index 4, with the 48-bit time
                2, 2, 0x28, 0x01, 0x00, 0x04, 0x00, 0x81, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06,
            ]
        )
    );
    assert_eq!(model.write(64), written);
    model.check(&buffer);

    let cleared = clear(&mut buffer);
    assert_eq!(cleared, [0, 3]);
    assert_eq!(model.clear_written(), cleared);
    model.check(&buffer);
}

/// Evicting a selected event that is older than a written one of its class leaves the written one
/// for the confirm to clear. Catches an eviction that takes a class's written events first
#[test]
fn evicting_a_selected_event_leaves_a_written_one_to_clear() {
    let config = EventBufferConfig::all_classes(2);
    let mut buffer = EventBuffer::new(config);
    let mut model = Model::new(config);
    model.check(&buffer);
    for op in [
        Op::Insert(Kind::Binary, 0, EventClass::Class1),
        Op::Insert(Kind::Counter, 1, EventClass::Class1),
        Op::SelectType(Kind::Counter, false, None),
        Op::Write(4096),
        Op::SelectType(Kind::Binary, false, None),
        // evicts the selected binary event, the oldest of its class
        Op::Insert(Kind::Analog, 2, EventClass::Class1),
        Op::ClearWritten,
        Op::Reset,
        Op::SelectClasses(EventClasses::all()),
        Op::Write(4096),
        Op::ClearWritten,
    ] {
        model.apply(&mut buffer, op);
        model.check(&buffer);
    }
    assert!(model.records.is_empty());
}

/// A READ in g2v2 and then a class READ each select one binary event of a class, and after a reset
/// both go in the default variation. Catches a selection in the default variation that forgets that
/// an earlier one of the same class and type wasn't, which the property rarely reaches
#[test]
fn a_reset_restores_a_variation_that_an_earlier_header_selected() {
    let config = EventBufferConfig::all_classes(3);
    let mut buffer = EventBuffer::new(config);
    let mut model = Model::new(config);
    for op in [
        Op::Insert(Kind::Binary, 0, EventClass::Class1),
        Op::Insert(Kind::Binary, 1, EventClass::Class1),
        Op::Insert(Kind::Binary, 2, EventClass::Class1),
        Op::SelectType(Kind::Binary, true, Some(1)),
        Op::SelectClass(EventClass::Class1, Some(1)),
        Op::Write(4096),
        Op::Reset,
        Op::SelectClasses(EventClasses::all()),
        Op::Write(4096),
    ] {
        model.apply(&mut buffer, op);
        model.check(&buffer);
    }
}

/// Two events of every type in every class, written and cleared in order: the property's classes
/// are too small for all of the types to have events in all of them at once
#[test]
fn every_class_and_type_at_once_keeps_the_order() {
    let config = EventBufferConfig::all_classes(16);
    let mut buffer = EventBuffer::new(config);
    let mut model = Model::new(config);
    let kinds = KINDS.into_iter().chain(KINDS);
    let inserts = kinds.flat_map(|kind| CLASSES.map(|class| Op::Insert(kind, 0, class)));
    let sends = [
        Op::SelectClasses(EventClasses::all()),
        Op::Write(4096),
        Op::ClearWritten,
    ];
    for op in inserts.chain(sends) {
        model.apply(&mut buffer, op);
        model.check(&buffer);
    }
    assert!(model.records.is_empty());
}

/// Every class full at once, which uses every slot, then one more event in
/// each class, which must evict the oldest event of that class, of another type, to make room
#[test]
fn each_class_holds_exactly_its_configured_maximum() {
    let config = EventBufferConfig {
        max_class_1: 1,
        max_class_2: 2,
        max_class_3: 3,
    };
    let mut buffer = EventBuffer::new(config);
    let mut model = Model::new(config);
    model.check(&buffer);

    let fill = [
        Op::Insert(Kind::DoubleBitBinary, 0, EventClass::Class3),
        Op::Insert(Kind::Counter, 0, EventClass::Class2),
        Op::Insert(Kind::Binary, 0, EventClass::Class1),
        Op::Insert(Kind::OctetString, 0, EventClass::Class3),
        Op::Insert(Kind::Analog, 0, EventClass::Class2),
        Op::Insert(Kind::FrozenCounter, 0, EventClass::Class3),
    ];
    for op in fill {
        model.apply(&mut buffer, op);
        model.check(&buffer);
    }

    // each one evicts the oldest event of its class: for the first two, that's neither the oldest
    // event of the buffer nor an event of the new one's type
    for (kind, class, created, discarded) in [
        (Kind::Analog, EventClass::Class1, 6, 2),
        (Kind::Analog, EventClass::Class2, 7, 1),
        (Kind::BinaryOutputStatus, EventClass::Class3, 8, 0),
    ] {
        let overflow = Err(InsertError::Overflow { created, discarded });
        assert_eq!(kind.insert(&mut buffer, 0, class), overflow);
        assert_eq!(model.insert(kind, 0, class), overflow);
        model.check(&buffer);
    }

    for op in [
        Op::Reset,
        Op::SelectClasses(EventClasses::all()),
        Op::Write(4096),
        Op::ClearWritten,
    ] {
        model.apply(&mut buffer, op);
        model.check(&buffer);
    }
    assert!(model.records.is_empty());
}

#[test]
fn class_counts_are_empty_only_at_zero() {
    assert!(ClassCount::default().is_empty());
    for class in CLASSES {
        let mut count = ClassCount::default();
        *class_count_mut(&mut count, class) = 1;
        assert!(!count.is_empty());
    }
}

/// Class reads written into small fragments, one of them led by a common time object: the
/// property doesn't generate CTO variations
#[test]
fn can_select_events_by_class_and_write_some() {
    let mut buffer = EventBuffer::new(EventBufferConfig::all_classes(3));
    let time = Time::synchronized(0);
    assert_eq!(
        buffer.insert(
            1,
            EventClass::Class1,
            &BinaryInput::new(true, Flags::ONLINE, time),
            EventBinaryInputVariation::Group2Var1,
        ),
        Ok(0)
    );
    assert_eq!(
        buffer.insert(
            2,
            EventClass::Class2,
            &Counter::new(23, Flags::ONLINE, time),
            EventCounterVariation::Group22Var2,
        ),
        Ok(1)
    );
    assert_eq!(
        buffer.insert(
            3,
            EventClass::Class3,
            &DoubleBitBinaryInput::new(DoubleBit::DeterminedOn, Flags::ONLINE, time),
            EventDoubleBitBinaryInputVariation::Group4Var3,
        ),
        Ok(2)
    );
    assert_eq!(
        buffer.insert(
            4,
            EventClass::Class2,
            &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(1234)),
            EventBinaryInputVariation::Group2Var1,
        ),
        Ok(3)
    );
    assert_eq!(
        buffer.insert(
            5,
            EventClass::Class1,
            &AnalogInput::new(42.0, Flags::ONLINE, time),
            EventAnalogInputVariation::Group32Var1,
        ),
        Ok(4)
    );

    // the class 2 events stay unselected
    assert_eq!(
        buffer.select_classes(EventClasses::new(true, false, true)),
        3
    );

    // the g2v1 event fits, but not the CTO, header and g4v3 event after it
    assert_eq!(write(&mut buffer, 24), (1, WriteProgress::Partial));
    assert_eq!(buffer.unwritten_classes(), EventClasses::all());
    assert_eq!(clear(&mut buffer), [0]);
    assert_eq!(buffer.unwritten_classes(), EventClasses::all());

    // the CTO and the g4v3 event fit, but not the g32v1 event after them
    assert_eq!(write(&mut buffer, 24), (1, WriteProgress::Partial));
    assert_eq!(
        buffer.unwritten_classes(),
        EventClasses::new(true, true, false)
    );
    assert_eq!(clear(&mut buffer), [2]);
    assert_eq!(
        buffer.unwritten_classes(),
        EventClasses::new(true, true, false)
    );
}
