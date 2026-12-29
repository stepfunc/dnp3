// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The events of one class and type, in three queues
//!
//! Events are selected, written and evicted oldest first, and are inserted last. So every written
//! event is older than every selected one, and those are older than the unselected ones.

use alloc::boxed::Box;

use super::log::UnsendableEvent;
use super::queue::{Queue, Slots};
use super::record::{Event, Record};
use crate::outstation::PointType;
use crate::outstation::database::EventClass;

/// The queue an event is in is its state
pub(super) struct Group {
    pub(super) class: EventClass,
    pub(super) point_type: PointType,
    /// in a response that awaits a confirm
    pub(super) written: Queue,
    /// to be written in the response in progress
    pub(super) selected: Queue,
    /// each in its default variation, so that selecting them all in it changes none of them
    pub(super) unselected: Queue,
    /// whether a written or selected event may have a variation other than its default
    pub(super) has_overrides: bool,
}

pub(super) const CLASSES: [EventClass; 3] =
    [EventClass::Class1, EventClass::Class2, EventClass::Class3];

const TYPES: [PointType; 8] = [
    PointType::BinaryInput,
    PointType::DoubleBitBinaryInput,
    PointType::BinaryOutputStatus,
    PointType::Counter,
    PointType::FrozenCounter,
    PointType::AnalogInput,
    PointType::AnalogOutputStatus,
    PointType::OctetString,
];

/// the number of groups
pub(super) const GROUPS: usize = CLASSES.len() * TYPES.len();

impl Group {
    /// an empty group for each class and type
    pub(super) fn all() -> Box<[Self]> {
        CLASSES
            .into_iter()
            .flat_map(|class| TYPES.map(|point_type| Self::new(class, point_type)))
            .collect()
    }

    fn new(class: EventClass, point_type: PointType) -> Self {
        Self {
            class,
            point_type,
            written: Queue::default(),
            selected: Queue::default(),
            unselected: Queue::default(),
            has_overrides: false,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.written.len().saturating_add(self.unwritten())
    }

    pub(super) fn unwritten(&self) -> usize {
        self.selected.len().saturating_add(self.unselected.len())
    }

    /// the queue whose first event is the oldest of the group, if it has any
    pub(super) fn oldest_queue(&mut self) -> Option<&mut Queue> {
        [&mut self.written, &mut self.selected, &mut self.unselected]
            .into_iter()
            .find(|queue| !queue.is_empty())
    }

    /// select every unselected event, changing each one with `set_variation`, if any
    pub(super) fn select_all<F>(&mut self, set_variation: Option<&F>, slots: &mut Slots<Record>)
    where
        F: Fn(&mut Event),
    {
        if let Some(set_variation) = set_variation {
            self.has_overrides = true;
            self.unselected
                .for_each(slots, |record| set_variation(&mut record.event));
        }
        self.selected.append(&mut self.unselected, slots);
    }

    /// select the oldest unselected event, changing it with `set_variation`, if any
    pub(super) fn select_first<F>(&mut self, set_variation: Option<&F>, slots: &mut Slots<Record>)
    where
        F: Fn(&mut Event),
    {
        if let (Some(set_variation), Some(record)) =
            (set_variation, self.unselected.first_mut(slots))
        {
            self.has_overrides = true;
            set_variation(&mut record.event);
        }
        self.unselected.move_first_to(&mut self.selected, slots);
    }

    /// return every event to `unselected`, in its default variation
    pub(super) fn reset(&mut self, slots: &mut Slots<Record>) {
        // the written events are the oldest and the unselected ones the newest
        let mut all = core::mem::take(&mut self.written);
        all.append(&mut self.selected, slots);
        if self.has_overrides {
            self.has_overrides = false;
            all.for_each(slots, |record| record.event.select_default_variation());
        }
        all.append(&mut self.unselected, slots);
        self.unselected = all;
    }

    /// the diagnostic of an event dropped from a response with `available` bytes for objects
    pub(super) fn unsendable(&self, record: &Record, available: usize) -> UnsendableEvent {
        UnsendableEvent {
            id: record.id,
            index: record.index,
            class: self.class,
            point_type: self.point_type,
            octets: record.event.octets(),
            available,
        }
    }
}
