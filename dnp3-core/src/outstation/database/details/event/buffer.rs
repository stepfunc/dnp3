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

use super::writer::EventWriter;

use crate::outstation::database::details::family::Family;
use crate::outstation::database::details::{Visits, WriteProgress};
use crate::outstation::ClassCount;
use records::{EventRecord, EventState, Events};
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
    fn matches(&self, class: EventClass) -> bool {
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

fn increment(count: &mut usize) {
    *count = count.saturating_add(1);
}

fn decrement(count: &mut usize) {
    *count = count.saturating_sub(1);
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum EventType {
    Binary,
    DoubleBitBinary,
    BinaryOutputStatus,
    Counter,
    FrozenCounter,
    Analog,
    AnalogOutputStatus,
    OctetString,
}

/// The event records, and the counts that change with each of their insertions, removals and
/// state changes. Nothing outside this module changes a record's state or a count.
mod records {
    use core::ops::ControlFlow;

    use scursor::WriteCursor;

    use super::super::list::VecList;
    use super::super::writer::EventWriter;
    use super::{decrement, increment, Event, EventType};
    use crate::app::EventClasses;
    use crate::outstation::database::details::{Visits, WriteProgress};
    use crate::outstation::database::{EventBufferConfig, EventClass};
    use crate::outstation::ClassCount;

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
    }

    /// The number of buffered events of each type
    #[derive(Copy, Clone, Default)]
    struct TypeCount {
        binary: usize,
        double_bit_binary: usize,
        binary_output_status: usize,
        counter: usize,
        frozen_counter: usize,
        analog: usize,
        analog_output_status: usize,
        octet_string: usize,
    }

    impl TypeCount {
        fn get_mut(&mut self, event_type: EventType) -> &mut usize {
            match event_type {
                EventType::Binary => &mut self.binary,
                EventType::DoubleBitBinary => &mut self.double_bit_binary,
                EventType::BinaryOutputStatus => &mut self.binary_output_status,
                EventType::Counter => &mut self.counter,
                EventType::FrozenCounter => &mut self.frozen_counter,
                EventType::Analog => &mut self.analog,
                EventType::AnalogOutputStatus => &mut self.analog_output_status,
                EventType::OctetString => &mut self.octet_string,
            }
        }
    }

    pub(super) struct Events {
        list: VecList<EventRecord>,
        // the most records each class holds
        config: EventBufferConfig,
        total: ClassCount,
        types: TypeCount,
        // records in the Written state
        written: ClassCount,
    }

    impl Events {
        pub(super) fn new(config: EventBufferConfig) -> Self {
            Self {
                list: VecList::new(config.capacity()),
                config,
                total: ClassCount::default(),
                types: TypeCount::default(),
                written: ClassCount::default(),
            }
        }

        pub(super) fn total(&self) -> ClassCount {
            self.total
        }

        pub(super) fn has_events(&self, event_type: EventType) -> bool {
            let mut types = self.types;
            *types.get_mut(event_type) > 0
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
            let event_type = record.event.event_type();
            let class = record.class;
            if self.list.add(record) {
                increment(self.types.get_mut(event_type));
                increment(self.total.get_mut(class));
            }
        }

        /// remove the oldest record of a class, whatever its type and state, returning its id
        #[cold]
        pub(super) fn remove_oldest(&mut self, class: EventClass) -> Option<u64> {
            let record = self.list.remove_first(|r| r.class == class)?;
            Self::uncount(&mut self.total, &mut self.types, &mut self.written, &record);
            Some(record.id)
        }

        /// remove every record matching the predicate, passing each one to `removed`
        pub(super) fn remove_all<F, R>(&mut self, predicate: F, mut removed: R) -> usize
        where
            F: FnMut(&EventRecord) -> bool,
            R: FnMut(&EventRecord),
        {
            let total = &mut self.total;
            let types = &mut self.types;
            let written = &mut self.written;
            self.list.remove_all(predicate, |record| {
                Self::uncount(total, types, written, record);
                removed(record);
            })
        }

        /// select unselected records the selector accepts, oldest first, up to the limit,
        /// returning how many it selected and how many records it visited
        pub(super) fn select<F>(&mut self, limit: Option<usize>, mut selector: F) -> (usize, Visits)
        where
            F: FnMut(EventClass, &mut Event) -> bool,
        {
            let limit = limit.unwrap_or(usize::MAX);
            let mut count: usize = 0;
            let mut visits = Visits::NONE;
            self.list.for_each_mut(|record| {
                visits.increment();
                if count >= limit {
                    return ControlFlow::Break(());
                }
                if record.state == EventState::Unselected
                    && selector(record.class, &mut record.event)
                {
                    record.state = EventState::Selected;
                    count = count.saturating_add(1);
                }
                ControlFlow::Continue(())
            });
            (count, visits)
        }

        /// write the selected records in order until the cursor is full, marking them written,
        /// and return how many were written
        pub(super) fn write(&mut self, cursor: &mut WriteCursor) -> (usize, WriteProgress) {
            let written = &mut self.written;
            let mut writer = EventWriter::new();
            let mut count: usize = 0;
            let mut progress = WriteProgress::Complete;
            self.list.for_each_mut(|record| {
                if record.state != EventState::Selected {
                    return ControlFlow::Continue(());
                }
                if record
                    .event
                    .write(record.index, cursor, &mut writer)
                    .is_err()
                {
                    progress = WriteProgress::Partial;
                    return ControlFlow::Break(());
                }
                Self::set_state(written, record, EventState::Written);
                count = count.saturating_add(1);
                ControlFlow::Continue(())
            });

            (count, progress)
        }

        /// return every record to the unselected state
        pub(super) fn reset(&mut self) {
            let written = &mut self.written;
            self.list.for_each_mut(|record| {
                Self::set_state(written, record, EventState::Unselected);
                ControlFlow::Continue(())
            });
        }

        fn set_state(written: &mut ClassCount, record: &mut EventRecord, state: EventState) {
            let count = written.get_mut(record.class);
            if record.state == EventState::Written {
                decrement(count);
            }
            if state == EventState::Written {
                increment(count);
            }
            record.state = state;
        }

        fn uncount(
            total: &mut ClassCount,
            types: &mut TypeCount,
            written: &mut ClassCount,
            record: &EventRecord,
        ) {
            decrement(types.get_mut(record.event.event_type()));
            decrement(total.get_mut(record.class));
            if record.state == EventState::Written {
                decrement(written.get_mut(record.class));
            }
        }
    }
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
    fn event_type(&self) -> EventType {
        match self {
            Event::Binary(_, _) => EventType::Binary,
            Event::DoubleBitBinary(_, _) => EventType::DoubleBitBinary,
            Event::BinaryOutputStatus(_, _) => EventType::BinaryOutputStatus,
            Event::Counter(_, _) => EventType::Counter,
            Event::FrozenCounter(_, _) => EventType::FrozenCounter,
            Event::Analog(_, _) => EventType::Analog,
            Event::AnalogOutputStatus(_, _) => EventType::AnalogOutputStatus,
            Event::OctetString(_, _) => EventType::OctetString,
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
    fn write(
        &self,
        index: u16,
        cursor: &mut WriteCursor,
        writer: &mut EventWriter,
    ) -> Result<(), BadWrite> {
        match &self {
            Event::Binary(evt, v) => writer.write(cursor, evt, index, v.selected),
            Event::DoubleBitBinary(evt, v) => writer.write(cursor, evt, index, v.selected),
            Event::BinaryOutputStatus(evt, v) => writer.write(cursor, evt, index, v.selected),
            Event::Counter(evt, v) => writer.write(cursor, evt, index, v.selected),
            Event::FrozenCounter(evt, v) => writer.write(cursor, evt, index, v.selected),
            Event::Analog(evt, v) => writer.write(cursor, evt, index, v.selected),
            Event::AnalogOutputStatus(evt, v) => writer.write(cursor, evt, index, v.selected),
            Event::OctetString(evt, v) => writer.write(cursor, evt, index, v.selected),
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
        self.events.has_events(T::EVENT_TYPE)
    }

    /// the number of events the buffer can hold, in every class
    pub(crate) fn capacity(&self) -> usize {
        self.events.capacity()
    }

    /// select events of the classes, returning how many it selected and how many it visited
    pub(crate) fn select_by_class(
        &mut self,
        classes: EventClasses,
        limit: Option<usize>,
    ) -> (usize, Visits) {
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
    ) -> (usize, Visits)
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
    ) -> (usize, Visits)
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

    fn select_default_variation<T>(&mut self, limit: Option<usize>) -> (usize, Visits)
    where
        T: Family,
    {
        self.events.select(limit, |_, event| {
            if event.event_type() == T::EVENT_TYPE {
                event.select_default_variation();
                true
            } else {
                false
            }
        })
    }

    /// write the selected events until the cursor is full, returning how many were written
    pub(crate) fn write_events(&mut self, cursor: &mut WriteCursor) -> (usize, WriteProgress) {
        self.events.write(cursor)
    }

    /// remove the written events, passing the id of each one to `cleared`, and return the number
    /// of events that remain in each class
    pub(crate) fn clear_written(&mut self, mut cleared: impl FnMut(u64)) -> ClassCount {
        self.events.remove_all(
            |record| record.state() == EventState::Written,
            |record| cleared(record.id()),
        );
        self.update_overflow();
        self.class_count()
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

    pub(crate) fn is_overflown(&self) -> bool {
        self.is_overflown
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
