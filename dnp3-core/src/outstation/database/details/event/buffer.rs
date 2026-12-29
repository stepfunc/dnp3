// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The events waiting to be sent, or to be confirmed
//!
//! Each class and type has a [`Group`] of three queues, and the queue an event is in is its state:
//!
//! - an insert adds it to `unselected`, evicting the oldest event of the class if it's full;
//! - a READ or an unsolicited response moves it to `selected`;
//! - writing it in a fragment moves it to `written`;
//! - the fragment's confirm removes it, and without one, a reset returns it to `unselected`.
//!
//! Events of several groups are written, cleared, evicted and, with a limit, selected in the order
//! they were inserted, which [`OldestFirst`] follows.

use alloc::boxed::Box;

use scursor::WriteCursor;

use super::group::{CLASSES, Group};
use super::oldest_first::OldestFirst;
use super::queue::Slots;
use super::record::{Event, Record};
use super::writer::EventWriter;
use crate::app::EventClasses;
use crate::outstation::database::details::WriteProgress;
use crate::outstation::database::details::family::Family;
use crate::outstation::database::{EventBufferConfig, EventClass};
use crate::outstation::read_log::ReadLog;
use crate::outstation::{BufferState, ClassCount, TypeCount};

pub(crate) struct EventBuffer {
    // the most events each class holds
    config: EventBufferConfig,
    slots: Slots<Record>,
    groups: Box<[Group]>,
    overflow: Overflow,
    next_id: u64,
}

/// Whether the buffer has overflowed, and whether a response has reported it
#[derive(Copy, Clone, Debug, PartialEq)]
enum Overflow {
    /// no event was evicted since the last overflow ended
    Clear,
    /// an event was evicted, and no response since has reported it: lasts until one does
    Unreported,
    /// a response reported it: lasts until no class is full
    Reported,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum InsertError {
    ClassMaxIsZero,
    Overflow { created: u64, discarded: u64 },
}

impl EventBuffer {
    pub(crate) fn new(config: EventBufferConfig) -> Self {
        Self {
            config,
            slots: Slots::new(config.capacity()),
            groups: Group::all(),
            overflow: Overflow::Clear,
            next_id: 0,
        }
    }

    pub(crate) fn insert<T>(
        &mut self,
        index: u16,
        class: EventClass,
        event: &T,
        default_variation: T::EventVariation,
    ) -> Result<u64, InsertError>
    where
        T: Family,
    {
        // before creating the event, which allocates for an octet string
        if self.config.max(class) == 0 {
            return Err(InsertError::ClassMaxIsZero);
        }
        self.insert_event(index, class, event.create_event(default_variation))
    }

    /// insert an event, evicting the oldest of its class if the class is full
    pub(crate) fn insert_event(
        &mut self,
        index: u16,
        class: EventClass,
        event: Event,
    ) -> Result<u64, InsertError> {
        if self.config.max(class) == 0 {
            return Err(InsertError::ClassMaxIsZero);
        }

        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);

        let discarded = if self.is_full(class) {
            self.evict_oldest(class)
        } else {
            None
        };

        let point_type = event.point_type();
        let group = self
            .groups
            .iter_mut()
            .find(|group| group.class == class && group.point_type == point_type);
        if let Some(group) = group {
            // There is always a slot: they number the sum of the class maximums, and this class
            // holds fewer events than its maximum
            group
                .unselected
                .push(Record { id, index, event }, &mut self.slots);
        }

        match discarded {
            Some(discarded) => {
                self.overflow = Overflow::Unreported;
                Err(InsertError::Overflow {
                    created: id,
                    discarded,
                })
            }
            None => Ok(id),
        }
    }

    /// remove the oldest event of a class, whatever its type and state, returning its id
    #[cold]
    fn evict_oldest(&mut self, class: EventClass) -> Option<u64> {
        let slots = &self.slots;
        let (_, queue) = self
            .groups
            .iter_mut()
            .filter(|group| group.class == class)
            .filter_map(|group| {
                let queue = group.oldest_queue()?;
                Some((queue.first(slots)?.id, queue))
            })
            .min_by_key(|(id, _)| *id)?;
        queue.pop(&mut self.slots).map(|record| record.id)
    }

    /// select events of the classes in their default variations, returning how many it selected
    pub(crate) fn select_by_class(&mut self, classes: EventClasses, limit: Option<usize>) -> usize {
        self.select(
            |group| classes.matches(group.class),
            limit,
            None::<fn(&mut Event)>,
        )
    }

    /// select events of a type, in a specific variation or in their default variations, returning
    /// how many it selected
    pub(crate) fn select_by_type<T>(
        &mut self,
        specific_variation: Option<T::EventVariation>,
        limit: Option<usize>,
    ) -> usize
    where
        T: Family,
    {
        let set_variation = specific_variation
            .map(|specific| move |event: &mut Event| set_variation::<T>(event, specific));
        self.select(
            |group| group.point_type == T::POINT_TYPE,
            limit,
            set_variation,
        )
    }

    /// select the unselected events of the groups that match, oldest first, up to the limit, and
    /// change each one with `set_variation`
    fn select<M, F>(&mut self, matches: M, limit: Option<usize>, set_variation: Option<F>) -> usize
    where
        M: Fn(&Group) -> bool,
        F: Fn(&mut Event),
    {
        let available = self
            .groups
            .iter()
            .filter(|group| matches(group))
            .map(|group| group.unselected.len())
            .fold(0, usize::saturating_add);
        if let Some(limit) = limit.filter(|limit| *limit < available) {
            self.select_oldest(matches, limit, set_variation);
            return limit;
        }
        for group in self.groups.iter_mut().filter(|group| matches(group)) {
            group.select_all(set_variation.as_ref(), &mut self.slots);
        }
        available
    }

    fn select_oldest<M, F>(&mut self, matches: M, limit: usize, set_variation: Option<F>)
    where
        M: Fn(&Group) -> bool,
        F: Fn(&mut Event),
    {
        let mut order = OldestFirst::new(&self.groups, &self.slots, |group| {
            matches(group).then_some(&group.unselected)
        });
        for _ in 0..limit {
            let Some(group) = order.next(&mut self.groups, &self.slots) else {
                return;
            };
            group.select_first(set_variation.as_ref(), &mut self.slots);
        }
    }

    /// write the selected events, oldest first, until the cursor is full, returning how many were
    /// written
    ///
    /// The cursor holds this response's objects, and the events go first, so an event that
    /// doesn't fit before any other is written can't fit an empty fragment of this response. It's
    /// removed with a warning, since it would hold back every event selected after it. It's gone
    /// without a callback, and isn't an overflow. An event that doesn't fit after others stays
    /// selected for the next fragment.
    // out of line: solicited and unsolicited responses share it, and inlining copies the event
    // writer into each
    #[inline(never)]
    pub(crate) fn write_events<L: ReadLog>(
        &mut self,
        cursor: &mut WriteCursor,
    ) -> (usize, WriteProgress) {
        let result = self.write_selected::<L>(cursor);
        // removing an event can leave room
        self.end_reported_overflow();
        result
    }

    fn write_selected<L: ReadLog>(&mut self, cursor: &mut WriteCursor) -> (usize, WriteProgress) {
        let available = cursor.remaining();
        let mut writer = EventWriter::new(cursor);
        let mut count: usize = 0;
        let mut order = OldestFirst::new(&self.groups, &self.slots, |group| Some(&group.selected));
        while let Some(group) = order.next(&mut self.groups, &self.slots) {
            let is_written = group
                .selected
                .first(&self.slots)
                .is_some_and(|x| x.event.write(x.index, &mut writer).is_ok());
            if is_written {
                count = count.saturating_add(1);
                group
                    .selected
                    .move_first_to(&mut group.written, &mut self.slots);
            } else if count > 0 {
                return (count, WriteProgress::Partial);
            } else if let Some(record) = group.selected.pop(&mut self.slots) {
                L::event_unsendable(group.unsendable(&record, available));
            }
        }
        (count, WriteProgress::Complete)
    }

    /// remove the written events, oldest first, passing the id of each one to `cleared`, and
    /// return the events that remain
    pub(crate) fn clear_written<F: FnMut(u64)>(&mut self, mut cleared: F) -> BufferState {
        let mut order = OldestFirst::new(&self.groups, &self.slots, |group| Some(&group.written));
        while let Some(group) = order.next(&mut self.groups, &self.slots) {
            if let Some(record) = group.written.pop(&mut self.slots) {
                cleared(record.id);
            }
        }
        self.end_reported_overflow();
        BufferState::new(self.class_count(), self.type_count())
    }

    /// remove the unselected events of the classes, returning how many it removed of each
    pub(crate) fn remove_unselected_by_class(&mut self, classes: EventClasses) -> ClassCount {
        let mut count = ClassCount::default();
        for group in &mut self.groups {
            if classes.matches(group.class) {
                add(count.get_mut(group.class), group.unselected.len());
                group.unselected.clear(&mut self.slots);
            }
        }
        self.end_reported_overflow();
        count
    }

    /// return every event to the unselected state, in its default variation
    pub(crate) fn reset(&mut self) {
        for group in &mut self.groups {
            group.reset(&mut self.slots);
        }
    }

    /// the number of events in `classes` that aren't written
    pub(crate) fn unwritten_events(&self, classes: EventClasses) -> usize {
        self.groups
            .iter()
            .filter(|group| classes.matches(group.class))
            .map(Group::unwritten)
            .fold(0, usize::saturating_add)
    }

    /// the classes with an event that isn't written
    pub(crate) fn unwritten_classes(&self) -> EventClasses {
        self.groups
            .iter()
            .filter(|group| group.unwritten() > 0)
            .fold(EventClasses::none(), |classes, group| {
                classes | group.class.into()
            })
    }

    /// true if the buffer holds at least one event of the type, whatever its state
    pub(crate) fn has_events<T>(&self) -> bool
    where
        T: Family,
    {
        self.type_count().get(T::POINT_TYPE) > 0
    }

    /// the number of events in each class, whatever their state
    pub(crate) fn class_count(&self) -> ClassCount {
        let mut count = ClassCount::default();
        for group in &self.groups {
            add(count.get_mut(group.class), group.len());
        }
        count
    }

    fn type_count(&self) -> TypeCount {
        let mut count = TypeCount::default();
        for group in &self.groups {
            add(count.get_mut(group.point_type), group.len());
        }
        count
    }

    /// true if the class holds its maximum, which a class with no room never does
    fn is_full(&self, class: EventClass) -> bool {
        let max = self.config.max(class);
        let count = self
            .groups
            .iter()
            .filter(|group| group.class == class)
            .map(Group::len)
            .fold(0, usize::saturating_add);
        max > 0 && count >= max
    }

    /// whether the buffer has overflowed, without reporting it
    pub(crate) fn is_overflown(&self) -> bool {
        self.overflow != Overflow::Clear
    }

    /// whether the buffer has overflowed, for a response that reports it
    pub(crate) fn report_overflow(&mut self) -> bool {
        let overflown = self.is_overflown();
        if overflown {
            self.overflow = Overflow::Reported;
            self.end_reported_overflow();
        }
        overflown
    }

    /// a reported overflow ends once no class is full
    fn end_reported_overflow(&mut self) {
        if self.overflow == Overflow::Reported && !CLASSES.iter().any(|x| self.is_full(*x)) {
            self.overflow = Overflow::Clear;
        }
    }
}

fn set_variation<T: Family>(event: &mut Event, specific: T::EventVariation) {
    if let Some(variation) = T::event_variation(event) {
        variation.select(specific);
    }
}

fn add(count: &mut usize, more: usize) {
    *count = count.saturating_add(more);
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    impl EventBuffer {
        /// What the operations rely on: each slot is in one queue or free, the events of a group are
        /// in order through its three queues and of its type, and only the written and selected
        /// events of a group that says so may have another variation than their default
        pub(in super::super) fn check_queues(&self) {
            let queues: Vec<_> = self
                .groups
                .iter()
                .flat_map(|x| [&x.written, &x.selected, &x.unselected])
                .collect();
            self.slots.check(&queues);

            for group in &self.groups {
                let written = group.written.values(&self.slots);
                let selected = group.selected.values(&self.slots);
                let unselected = group.unselected.values(&self.slots);
                assert!(unselected.iter().all(|x| x.event.has_default_variation()));
                if !group.has_overrides {
                    let mut in_flight = written.iter().chain(&selected);
                    assert!(in_flight.all(|x| x.event.has_default_variation()));
                }

                let events = [written, selected, unselected].concat();
                assert!(events.is_sorted_by(|a, b| a.id < b.id));
                let mut types = events.iter().map(|x| x.event.point_type());
                assert!(types.all(|x| x == group.point_type));
            }
        }

        /// the number of events of each type
        pub(in super::super) fn types(&self) -> TypeCount {
            self.type_count()
        }
    }
}
