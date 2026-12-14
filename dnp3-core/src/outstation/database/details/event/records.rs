// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The event records, and the counts that change with each of their insertions, removals and
//! state changes. Nothing outside this module changes a record's state or a count.

use scursor::WriteCursor;

use super::buffer::{decrement, increment, Event};
use super::list::{VecList, Visit};
use super::log::UnsendableEvent;
use super::writer::EventWriter;
use crate::app::EventClasses;
use crate::outstation::database::details::WriteProgress;
use crate::outstation::database::{EventBufferConfig, EventClass};
use crate::outstation::read_log::ReadLog;
use crate::outstation::{ClassCount, PointType, TypeCount};

#[derive(Copy, Clone, Debug, PartialEq)]
pub(super) enum EventState {
    Unselected,
    Selected,
    Written,
}

#[derive(Debug, PartialEq)]
pub(super) struct EventRecord {
    index: u16,
    id: u64,
    class: EventClass,
    event: Event,
    state: EventState,
}

impl EventRecord {
    pub(super) fn new(index: u16, id: u64, class: EventClass, event: Event) -> Self {
        Self {
            index,
            id,
            class,
            event,
            state: EventState::Unselected,
        }
    }

    pub(super) fn id(&self) -> u64 {
        self.id
    }

    pub(super) fn class(&self) -> EventClass {
        self.class
    }

    pub(super) fn state(&self) -> EventState {
        self.state
    }

    /// the diagnostic of the record dropped from a response with `available` bytes for objects
    fn unsendable(&self, available: usize) -> UnsendableEvent {
        UnsendableEvent {
            id: self.id,
            index: self.index,
            class: self.class,
            point_type: self.event.point_type(),
            octets: self.event.octets(),
            available,
        }
    }
}

pub(super) struct Events {
    list: VecList<EventRecord>,
    // the most records each class holds
    config: EventBufferConfig,
    total: ClassCount,
    types: TypeCount,
    // The records in the Selected state, and per class the records in the Written state. Both
    // stay exact at every state change and removal, so `write` and `reset` can return at once
    // when they say there's nothing to do.
    selected: usize,
    written: ClassCount,
}

impl Events {
    pub(super) fn new(config: EventBufferConfig) -> Self {
        Self {
            list: VecList::new(config.capacity()),
            config,
            total: ClassCount::default(),
            types: TypeCount::default(),
            selected: 0,
            written: ClassCount::default(),
        }
    }

    pub(super) fn total(&self) -> ClassCount {
        self.total
    }

    pub(super) fn types(&self) -> TypeCount {
        self.types
    }

    pub(super) fn has_events(&self, point_type: PointType) -> bool {
        self.types.get(point_type) > 0
    }

    /// the most records the class holds
    pub(super) fn max(&self, class: EventClass) -> usize {
        self.config.max(class)
    }

    /// the number of records the list holds, the sum of the class maxima
    pub(super) fn capacity(&self) -> usize {
        self.config.capacity()
    }

    /// true if the class holds its maximum, which a class with no room never does
    pub(super) fn is_full(&self, class: EventClass) -> bool {
        let max = self.max(class);
        max > 0 && self.total.get(class) >= max
    }

    /// the number of records in `classes` that aren't written
    pub(super) fn unwritten_count(&self, classes: EventClasses) -> usize {
        [EventClass::Class1, EventClass::Class2, EventClass::Class3]
            .into_iter()
            .filter(|class| classes.matches(*class))
            .map(|class| {
                self.total
                    .get(class)
                    .saturating_sub(self.written.get(class))
            })
            .fold(0, usize::saturating_add)
    }

    pub(super) fn unwritten_classes(&self) -> EventClasses {
        let total = self.total;
        let written = self.written;
        EventClasses::new(
            total.num_class_1 > written.num_class_1,
            total.num_class_2 > written.num_class_2,
            total.num_class_3 > written.num_class_3,
        )
    }

    /// append an unselected record
    ///
    /// The list always has room for it. Its capacity is the sum of the class maxima, and
    /// `EventBuffer::insert` pushes a record only when its class holds fewer than its
    /// maximum, after evicting the class's oldest record if the class was full, so the other
    /// classes can't fill the list. If the list were full anyway, the record would be dropped
    /// and the counts left as they are, still matching the list.
    pub(super) fn push(&mut self, record: EventRecord) {
        let point_type = record.event.point_type();
        let class = record.class;
        if self.list.add(record) {
            increment(self.types.get_mut(point_type));
            increment(self.total.get_mut(class));
        }
    }

    /// remove the oldest record of a class, whatever its type and state, returning its id
    #[cold]
    pub(super) fn remove_oldest(&mut self, class: EventClass) -> Option<u64> {
        let record = self.list.remove_first(|r| r.class == class)?;
        Self::uncount(
            &mut self.total,
            &mut self.types,
            &mut self.selected,
            &mut self.written,
            &record,
        );
        Some(record.id)
    }

    /// remove every record matching the predicate, passing each one to `removed`
    pub(super) fn remove_all<F, R>(&mut self, predicate: F, mut removed: R)
    where
        F: FnMut(&EventRecord) -> bool,
        R: FnMut(&EventRecord),
    {
        let total = &mut self.total;
        let types = &mut self.types;
        let selected = &mut self.selected;
        let written = &mut self.written;
        self.list.remove_all(predicate, |record| {
            Self::uncount(total, types, selected, written, record);
            removed(record);
        });
    }

    /// remove the written records, passing each one to `removed`
    pub(super) fn remove_written<R: FnMut(&EventRecord)>(&mut self, removed: R) {
        if self.written.is_empty() {
            return;
        }
        self.remove_all(|record| record.state == EventState::Written, removed);
    }

    /// select unselected records the selector accepts, oldest first, up to the limit,
    /// returning how many it selected
    pub(super) fn select<F>(&mut self, limit: Option<usize>, mut selector: F) -> usize
    where
        F: FnMut(EventClass, &mut Event) -> bool,
    {
        let limit = limit.unwrap_or(usize::MAX);
        let mut count: usize = 0;
        self.list.visit_mut(|record| {
            if count >= limit {
                return Visit::Stop;
            }
            if record.state == EventState::Unselected && selector(record.class, &mut record.event) {
                record.state = EventState::Selected;
                count = count.saturating_add(1);
            }
            Visit::Keep
        });
        self.selected = self.selected.saturating_add(count);
        count
    }

    /// write the selected records in order until the cursor is full, marking them written,
    /// and return how many were written
    ///
    /// The cursor holds this response's objects, and the events go first, so a record that fails
    /// before any other is written fails in an empty fragment of this response and can never be
    /// sent in one. It's removed, with a warning, and writing goes on with the next record: an
    /// event left selected would hold back every event selected after it. A record that fails
    /// after others is left selected for the next fragment.
    pub(super) fn write<L: ReadLog>(&mut self, cursor: &mut WriteCursor) -> (usize, WriteProgress) {
        if self.selected == 0 {
            return (0, WriteProgress::Complete);
        }
        let available = cursor.remaining();
        let total = &mut self.total;
        let types = &mut self.types;
        let selected = &mut self.selected;
        let written = &mut self.written;
        let mut writer = EventWriter::new(cursor);
        let mut count: usize = 0;
        let mut progress = WriteProgress::Complete;
        self.list.visit_mut(|record| {
            if record.state != EventState::Selected {
                return Visit::Keep;
            }
            if record.event.write(record.index, &mut writer).is_ok() {
                record.state = EventState::Written;
                decrement(selected);
                increment(written.get_mut(record.class));
                count = count.saturating_add(1);
                return Visit::Keep;
            }
            if count > 0 {
                progress = WriteProgress::Partial;
                return Visit::Stop;
            }
            L::event_unsendable(record.unsendable(available));
            Self::uncount(total, types, selected, written, record);
            Visit::Remove
        });

        (count, progress)
    }

    /// return every record to the unselected state
    pub(super) fn reset(&mut self) {
        if self.selected == 0 && self.written.is_empty() {
            return;
        }
        self.list.visit_mut(|record| {
            record.state = EventState::Unselected;
            Visit::Keep
        });
        self.selected = 0;
        self.written = ClassCount::default();
    }

    fn uncount(
        total: &mut ClassCount,
        types: &mut TypeCount,
        selected: &mut usize,
        written: &mut ClassCount,
        record: &EventRecord,
    ) {
        decrement(types.get_mut(record.event.point_type()));
        decrement(total.get_mut(record.class));
        match record.state {
            EventState::Unselected => {}
            EventState::Selected => decrement(selected),
            EventState::Written => decrement(written.get_mut(record.class)),
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::outstation::database::config::EventOctetStringVariation;
    use crate::outstation::database::details::event::buffer::Variation;
    use crate::outstation::read_log::Tracing;

    /// Catches a removal that leaves `selected` counting the removed records, which only the
    /// early returns of `write` and `reset` read
    #[test]
    fn removing_unsendable_records_leaves_none_selected() {
        let mut events = Events::new(EventBufferConfig::all_classes(2));
        for id in 0..2 {
            let event = Event::OctetString(
                vec![0xAA; 255].into_boxed_slice(),
                Variation::new(EventOctetStringVariation),
            );
            events.push(EventRecord::new(0, id, EventClass::Class1, event));
        }
        assert_eq!(events.select(None, |_, _| true), 2);

        let mut buffer = [0u8; 16];
        let mut cursor = WriteCursor::new(&mut buffer);
        assert_eq!(
            events.write::<Tracing>(&mut cursor),
            (0, WriteProgress::Complete)
        );
        assert_eq!(events.selected, 0);
        assert_eq!(events.total(), ClassCount::default());
    }
}
