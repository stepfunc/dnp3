// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::boxed::Box;
use core::fmt::Debug;
use core::ops::BitOr;

use crate::app::measurement::{self};
use crate::app::EventClasses;
use crate::outstation::database::config::*;
use crate::outstation::database::variations::*;
use crate::outstation::database::{EventBufferConfig, EventClass};

use crate::util::BadWrite;

use super::records::{EventRecord, EventState, Events};
use super::writer::EventWriter;

use crate::outstation::database::details::family::Family;
use crate::outstation::database::details::WriteProgress;
use crate::outstation::read_log::ReadLog;
use crate::outstation::{BufferState, ClassCount, PointType};
use scursor::WriteCursor;

impl From<EventClass> for EventClasses {
    fn from(x: EventClass) -> Self {
        match x {
            EventClass::Class1 => EventClasses::new(true, false, false),
            EventClass::Class2 => EventClasses::new(false, true, false),
            EventClass::Class3 => EventClasses::new(false, false, true),
        }
    }
}

impl BitOr<EventClass> for EventClass {
    type Output = EventClasses;

    fn bitor(self, rhs: EventClass) -> Self::Output {
        let lhs: EventClasses = self.into();
        let rhs: EventClasses = rhs.into();
        lhs | rhs
    }
}

impl EventClasses {
    pub(super) fn matches(&self, class: EventClass) -> bool {
        match class {
            EventClass::Class1 => self.class1,
            EventClass::Class2 => self.class2,
            EventClass::Class3 => self.class3,
        }
    }
}

impl BitOr<EventClasses> for EventClasses {
    type Output = EventClasses;

    fn bitor(self, rhs: EventClasses) -> Self::Output {
        EventClasses::new(
            self.class1 | rhs.class1,
            self.class2 | rhs.class2,
            self.class3 | rhs.class3,
        )
    }
}

impl Default for EventClasses {
    fn default() -> Self {
        Self::new(false, false, false)
    }
}

pub(super) fn increment(count: &mut usize) {
    *count = count.saturating_add(1);
}

pub(super) fn decrement(count: &mut usize) {
    *count = count.saturating_sub(1);
}

#[derive(Debug, PartialEq)]
pub(crate) struct Variation<T>
where
    T: Copy,
{
    default: T,
    selected: T,
}

impl<T> Variation<T>
where
    T: Copy,
{
    pub(crate) fn new(default: T) -> Self {
        Self {
            default,
            selected: default,
        }
    }

    fn select(&mut self, variation: T) {
        self.selected = variation
    }

    fn select_default(&mut self) {
        self.selected = self.default
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Event {
    Binary(
        measurement::BinaryInput,
        Variation<EventBinaryInputVariation>,
    ),
    DoubleBitBinary(
        measurement::DoubleBitBinaryInput,
        Variation<EventDoubleBitBinaryInputVariation>,
    ),
    BinaryOutputStatus(
        measurement::BinaryOutputStatus,
        Variation<EventBinaryOutputStatusVariation>,
    ),
    Counter(measurement::Counter, Variation<EventCounterVariation>),
    FrozenCounter(
        measurement::FrozenCounter,
        Variation<EventFrozenCounterVariation>,
    ),
    Analog(
        measurement::AnalogInput,
        Variation<EventAnalogInputVariation>,
    ),
    AnalogOutputStatus(
        measurement::AnalogOutputStatus,
        Variation<EventAnalogOutputStatusVariation>,
    ),
    OctetString(Box<[u8]>, Variation<EventOctetStringVariation>),
}

impl Event {
    pub(super) fn point_type(&self) -> PointType {
        match self {
            Event::Binary(_, _) => PointType::BinaryInput,
            Event::DoubleBitBinary(_, _) => PointType::DoubleBitBinaryInput,
            Event::BinaryOutputStatus(_, _) => PointType::BinaryOutputStatus,
            Event::Counter(_, _) => PointType::Counter,
            Event::FrozenCounter(_, _) => PointType::FrozenCounter,
            Event::Analog(_, _) => PointType::AnalogInput,
            Event::AnalogOutputStatus(_, _) => PointType::AnalogOutputStatus,
            Event::OctetString(_, _) => PointType::OctetString,
        }
    }

    /// the length of an octet string
    pub(super) fn octets(&self) -> Option<usize> {
        match self {
            Event::OctetString(bytes, _) => Some(bytes.len()),
            _ => None,
        }
    }

    fn select_default_variation(&mut self) {
        match self {
            Event::Binary(_, v) => v.select_default(),
            Event::DoubleBitBinary(_, v) => v.select_default(),
            Event::BinaryOutputStatus(_, v) => v.select_default(),
            Event::Counter(_, v) => v.select_default(),
            Event::FrozenCounter(_, v) => v.select_default(),
            Event::Analog(_, v) => v.select_default(),
            Event::AnalogOutputStatus(_, v) => v.select_default(),
            Event::OctetString(_, v) => v.select_default(),
        }
    }

    #[inline]
    pub(super) fn write(&self, index: u16, writer: &mut EventWriter) -> Result<(), BadWrite> {
        match &self {
            Event::Binary(evt, v) => writer.write(evt, index, v.selected),
            Event::DoubleBitBinary(evt, v) => writer.write(evt, index, v.selected),
            Event::BinaryOutputStatus(evt, v) => writer.write(evt, index, v.selected),
            Event::Counter(evt, v) => writer.write(evt, index, v.selected),
            Event::FrozenCounter(evt, v) => writer.write(evt, index, v.selected),
            Event::Analog(evt, v) => writer.write(evt, index, v.selected),
            Event::AnalogOutputStatus(evt, v) => writer.write(evt, index, v.selected),
            Event::OctetString(evt, v) => writer.write(evt, index, v.selected),
        }
    }
}

pub(crate) struct EventBuffer {
    events: Events,
    is_overflown: bool,
    next: u64,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum InsertError {
    ClassMaxIsZero,
    Overflow { created: u64, discarded: u64 },
}

impl EventBuffer {
    pub(crate) fn new(config: EventBufferConfig) -> Self {
        Self {
            events: Events::new(config),
            is_overflown: false,
            next: 0,
        }
    }

    pub(crate) fn unwritten_classes(&self) -> EventClasses {
        self.events.unwritten_classes()
    }

    /// the number of events in `classes` that aren't written
    pub(crate) fn unwritten_events(&self, classes: EventClasses) -> usize {
        self.events.unwritten_count(classes)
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
        if self.events.max(class) == 0 {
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
        if self.events.max(class) == 0 {
            return Err(InsertError::ClassMaxIsZero);
        }

        let id = self.next;
        self.next = self.next.wrapping_add(1);

        let discarded = if self.events.is_full(class) {
            self.events.remove_oldest(class)
        } else {
            None
        };

        self.events.push(EventRecord::new(index, id, class, event));

        match discarded {
            Some(discarded) => {
                self.is_overflown = true;
                Err(InsertError::Overflow {
                    created: id,
                    discarded,
                })
            }
            None => Ok(id),
        }
    }

    /// true if the buffer holds at least one event of the type, whatever its state
    pub(crate) fn has_events<T>(&self) -> bool
    where
        T: Family,
    {
        self.events.has_events(T::POINT_TYPE)
    }

    /// the number of events the buffer can hold, in every class
    pub(crate) fn capacity(&self) -> usize {
        self.events.capacity()
    }

    /// select events of the classes, returning how many it selected
    pub(crate) fn select_by_class(&mut self, classes: EventClasses, limit: Option<usize>) -> usize {
        // nothing to select, so an unsolicited check or a class READ doesn't walk the other
        // classes' events
        if !(classes & self.unwritten_classes()).any() {
            return 0;
        }
        self.events.select(limit, |class, event| {
            if classes.matches(class) {
                event.select_default_variation();
                true
            } else {
                false
            }
        })
    }

    pub(crate) fn select_by_type<T>(
        &mut self,
        specific_variation: Option<T::EventVariation>,
        limit: Option<usize>,
    ) -> usize
    where
        T: Family,
    {
        match specific_variation {
            Some(x) => self.select_specific_variation::<T>(limit, x),
            None => self.select_default_variation::<T>(limit),
        }
    }

    fn select_specific_variation<T>(
        &mut self,
        limit: Option<usize>,
        variation: T::EventVariation,
    ) -> usize
    where
        T: Family,
    {
        self.events
            .select(limit, |_, event| match T::event_variation(event) {
                Some(v) => {
                    v.select(variation);
                    true
                }
                None => false,
            })
    }

    fn select_default_variation<T>(&mut self, limit: Option<usize>) -> usize
    where
        T: Family,
    {
        self.events.select(limit, |_, event| {
            if event.point_type() == T::POINT_TYPE {
                event.select_default_variation();
                true
            } else {
                false
            }
        })
    }

    /// write the selected events until the cursor is full, returning how many were written
    ///
    /// An event that can't fit the cursor before any other is written is removed instead, with
    /// a warning: no fragment of this response could carry it. It's gone without a callback, and
    /// isn't an overflow. Its removal can leave no class full, but the overflow it leaves stays
    /// until a response reports it ([`Self::report_overflow`]): it may be a real one that no
    /// response has carried yet.
    // out of line: solicited and unsolicited responses share it, and inlining copies the event
    // writer into each
    #[inline(never)]
    pub(crate) fn write_events<L: ReadLog>(
        &mut self,
        cursor: &mut WriteCursor,
    ) -> (usize, WriteProgress) {
        self.events.write::<L>(cursor)
    }

    /// remove the written events, passing the id of each one to `cleared`, and return the events
    /// that remain
    pub(crate) fn clear_written<F: FnMut(u64)>(&mut self, mut cleared: F) -> BufferState {
        self.events.remove_written(|record| cleared(record.id()));
        self.update_overflow();
        BufferState::new(self.class_count(), self.events.types())
    }

    pub(crate) fn remove_unselected_by_class(&mut self, classes: EventClasses) -> ClassCount {
        let mut count = ClassCount::default();
        self.events.remove_all(
            |record| record.state() == EventState::Unselected && classes.matches(record.class()),
            |record| increment(count.get_mut(record.class())),
        );
        self.update_overflow();
        count
    }

    /// the number of events in each class, whatever their state
    pub(crate) fn class_count(&self) -> ClassCount {
        self.events.total()
    }

    pub(crate) fn reset(&mut self) {
        self.events.reset();
    }

    /// whether the buffer has overflowed, without reporting it
    pub(crate) fn is_overflown(&self) -> bool {
        self.is_overflown
    }

    /// whether the buffer has overflowed, for a response that reports it: an overflow that no
    /// full class sustains, which only a dropped event leaves, ends once reported
    pub(crate) fn report_overflow(&mut self) -> bool {
        let overflown = self.is_overflown;
        self.update_overflow();
        overflown
    }

    /// the overflow persists until no class is full
    fn update_overflow(&mut self) {
        let is_any_full = [EventClass::Class1, EventClass::Class2, EventClass::Class3]
            .into_iter()
            .any(|class| self.events.is_full(class));

        if !is_any_full {
            self.is_overflown = false;
        }
    }
}
