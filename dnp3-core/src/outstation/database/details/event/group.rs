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
use super::record::Record;
use crate::outstation::PointType;
use crate::outstation::database::EventClass;
use crate::outstation::database::read::EventTarget;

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

const TYPES: &[PointType] = &[
    PointType::BinaryInput,
    #[cfg(feature = "double-bit-inputs")]
    PointType::DoubleBitBinaryInput,
    PointType::BinaryOutputStatus,
    PointType::Counter,
    PointType::FrozenCounter,
    PointType::AnalogInput,
    PointType::AnalogOutputStatus,
    PointType::OctetString,
];

impl Group {
    /// an empty group for each class and type
    pub(super) fn all() -> Box<[Self]> {
        CLASSES
            .into_iter()
            .flat_map(|class| {
                TYPES
                    .iter()
                    .map(move |point_type| Self::new(class, *point_type))
            })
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

    /// the oldest event, whatever its state
    pub(super) fn oldest<'a>(&self, slots: &'a Slots<Record>) -> Option<&'a Record> {
        let mut queues = [&self.written, &self.selected, &self.unselected].into_iter();
        queues.find_map(|queue| queue.first(slots))
    }

    /// remove the oldest event, whatever its state
    pub(super) fn pop_oldest(&mut self, slots: &mut Slots<Record>) -> Option<Record> {
        let queues = [&mut self.written, &mut self.selected, &mut self.unselected];
        queues.into_iter().find_map(|queue| queue.pop(slots))
    }

    /// whether a READ of `target` selects events of this group
    pub(super) fn is_in(&self, target: EventTarget) -> bool {
        match target {
            EventTarget::Class(class) => self.class == class,
            _ => target.point_type() == Some(self.point_type),
        }
    }

    /// select every unselected event, in the variation `target` asks for, if any
    pub(super) fn select_all(&mut self, target: EventTarget, slots: &mut Slots<Record>) {
        if target.has_variation() && self.unselected.len() > 0 {
            self.has_overrides = true;
            self.unselected
                .for_each(slots, |record| record.event.select_variation(target));
        }
        self.selected.append(&mut self.unselected, slots);
    }

    /// select the oldest unselected event, in the variation `target` asks for, if any
    pub(super) fn select_first(&mut self, target: EventTarget, slots: &mut Slots<Record>) {
        self.has_overrides |= target.has_variation();
        if let Some(record) = self.unselected.first_mut(slots) {
            record.event.select_variation(target);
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
