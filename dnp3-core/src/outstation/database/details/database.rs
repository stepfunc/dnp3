// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::EventClasses;
use crate::app::Iin2;
use crate::outstation::database::details::event::buffer::{EventBuffer, InsertError};
use crate::outstation::database::details::family::{Family, UpdatableFlags};
use crate::outstation::database::details::range::static_db::{PointConfig, StaticDatabase};
use crate::outstation::database::read::{DeviceValues, EventTarget, ReadHeader};
use crate::outstation::database::{
    ClassZeroConfig, EventBufferConfig, EventsInfo, ResponseInfo, UpdateFlagsType, UpdateInfo,
    UpdateOptions,
};

use crate::app::measurement::{
    AnalogInput, AnalogOutputStatus, BinaryInput, BinaryOutputStatus, Counter,
    DoubleBitBinaryInput, Flags, FrozenCounter, OctetString, Time,
};
use crate::app::parse::cost::{names, Named};
use crate::app::parse::parser::HeaderCollection;
use crate::outstation::database::assign::Assignments;
use crate::outstation::database::details::attrs::map::SetMap;
use crate::outstation::database::details::budget::{OverBudget, Pool, WorkBudget};
use crate::outstation::database::details::WriteProgress;
use crate::outstation::read_log::ReadLog;
use crate::outstation::{BufferState, ClassCount, PointIndices};
use scursor::WriteCursor;

pub(crate) struct Database {
    static_db: StaticDatabase,
    event_buffer: EventBuffer,
    attrs: super::attrs::AttrHandler,
}

impl Database {
    pub(crate) fn new(
        max_read_selection: u16,
        class_zero_config: ClassZeroConfig,
        config: EventBufferConfig,
    ) -> Self {
        Self {
            static_db: StaticDatabase::new(max_read_selection, class_zero_config),
            event_buffer: EventBuffer::new(config),
            attrs: super::attrs::AttrHandler::new(super::attrs::AttrHandler::MAX_SELECTED),
        }
    }

    /// the event buffer, which the no-panic check drives directly
    #[cfg(all(test, dnp3_no_panic))]
    pub(crate) fn event_buffer(&mut self) -> &mut EventBuffer {
        &mut self.event_buffer
    }

    pub(crate) fn get_attr_map(&mut self) -> &mut SetMap {
        self.attrs.get_attr_map()
    }

    pub(crate) fn reset(&mut self) {
        self.static_db.reset();
        self.event_buffer.reset();
        self.attrs.reset();
    }

    pub(crate) fn set_analog_deadband(&mut self, index: u16, deadband: f64) -> Option<f64> {
        self.static_db.set_analog_deadband(index, deadband)
    }

    /// Clear the events a confirmed response carried, calling `cleared` with each event's id, and
    /// return the events that remain
    pub(crate) fn clear_written_events<F: FnMut(u64)>(&mut self, cleared: F) -> BufferState {
        self.event_buffer.clear_written(cleared)
    }

    pub(crate) fn unwritten_classes(&self) -> EventClasses {
        self.event_buffer.unwritten_classes()
    }

    /// The number of events in `classes` that aren't written
    pub(crate) fn unwritten_events(&self, classes: EventClasses) -> usize {
        self.event_buffer.unwritten_events(classes)
    }

    /// whether the buffer has overflowed, for a response that reports it, which can end it
    pub(crate) fn report_overflow(&mut self) -> bool {
        self.event_buffer.report_overflow()
    }

    /// Start the selection for a READ from a reset, so that it never inherits what an earlier
    /// selection left selected or written
    ///
    /// The internal indications it reports are `device`'s, with the events' bits as they are
    /// now: the overflow is only peeked, since the response's header reports it.
    ///
    /// Only an admitted READ is selected, so its work is bounded by its admission
    pub(crate) fn select_read<L: ReadLog>(
        &mut self,
        headers: impl Iterator<Item = ReadHeader>,
        device: DeviceValues,
    ) -> Iin2 {
        self.reset();
        let events = EventsInfo {
            unwritten_classes: self.unwritten_classes(),
            is_overflown: self.event_buffer.is_overflown(),
        };
        self.static_db.capture(DeviceValues {
            iin: device.iin | events.iin(),
            ..device
        });
        let iin2 = headers.fold(Iin2::default(), |iin2, header| {
            iin2 | self.select_by_header(header)
        });
        self.attrs.log_refused::<L>();
        iin2
    }

    /// Admit the headers of a request whose records fit the budget of one request, scaled to the
    /// points, attribute sets and event capacity
    ///
    /// Each header that names records is counted against its pool, a range counting the points
    /// installed in it, but no more than one past what remains, so that one over is seen
    pub(crate) fn admit(&self, headers: &HeaderCollection) -> Result<(), OverBudget> {
        let function = headers.function();
        let mut budget = self.work_budget();
        for header in headers.iter() {
            if let Some(named) = names(function, header) {
                let pool = Self::pool(named);
                budget.charge(pool, self.count(named, budget.limit(pool)))?;
            }
        }
        Ok(())
    }

    /// The budget of a request, scaled to the points, attribute sets and event capacity
    pub(crate) fn work_budget(&self) -> WorkBudget {
        let static_records = self
            .static_db
            .point_count()
            .saturating_add(self.attrs.set_count());
        WorkBudget::new(static_records, self.event_buffer.capacity())
    }

    /// The pool the records `named` count against
    fn pool(named: Named) -> Pool {
        match named {
            Named::Read(ReadHeader::Event(..)) => Pool::Event,
            Named::Read(
                ReadHeader::Class0
                | ReadHeader::Static(..)
                | ReadHeader::Attr(_)
                | ReadHeader::Iin(_)
                | ReadHeader::Time,
            )
            | Named::Points(..)
            | Named::PointList(..) => Pool::Static,
        }
    }

    /// The records `named` names, counting at most `limit` in a range or an index list: the points
    /// of a type or of class 0, the points installed in a range, each index of a list whose point
    /// is installed, as often as it appears, the event buffer's capacity for events, and the
    /// attribute sets, all of them or those of a range
    ///
    /// A header that selects nothing, such as one for frozen analogs, names nothing, and the
    /// outstation's internal indications and time are no records.
    fn count(&self, named: Named, limit: usize) -> usize {
        match named {
            Named::Read(ReadHeader::Iin(_) | ReadHeader::Time) => 0,
            Named::Read(ReadHeader::Class0) => self.static_db.class_zero_points(),
            Named::Read(ReadHeader::Static(target, range)) => {
                self.static_db.count(target, range, limit)
            }
            Named::Read(ReadHeader::Event(target, _)) => self.event_records(target),
            Named::Read(ReadHeader::Attr(header)) => self.attrs.sets_named(header),
            Named::Points(point_type, indices) => {
                self.static_db.count_points(point_type, indices, limit)
            }
            Named::PointList(point_type, list) => list
                .iter()
                .filter(|index| {
                    let point = PointIndices::Range(*index, *index);
                    self.static_db.count_points(point_type, point, 1) > 0
                })
                .take(limit)
                .count(),
        }
    }

    /// The event records a READ header of `target` names: the buffer's capacity, since one header
    /// can walk all of it whatever its count, or nothing for frozen analogs, which aren't stored
    pub(crate) fn event_records(&self, target: EventTarget) -> usize {
        match target {
            EventTarget::FrozenAnalog(_) => 0,
            EventTarget::Class(_)
            | EventTarget::Binary(_)
            | EventTarget::DoubleBitBinary(_)
            | EventTarget::BinaryOutputStatus(_)
            | EventTarget::Counter(_)
            | EventTarget::FrozenCounter(_)
            | EventTarget::Analog(_)
            | EventTarget::AnalogOutputStatus(_)
            | EventTarget::OctetString => self.event_buffer.capacity(),
        }
    }

    /// Apply an ASSIGN_CLASS request: check every assignment against the installed points first,
    /// then change the class of their points, so a request with any error changes nothing
    pub(crate) fn assign_classes(&mut self, headers: &HeaderCollection) -> Result<(), Iin2> {
        for assignment in Assignments::new(headers) {
            self.static_db.check_assignment(assignment?)?;
        }
        for assignment in Assignments::new(headers).flatten() {
            self.static_db.assign(assignment);
        }
        Ok(())
    }

    /// Start the selection of the events in `classes` for an unsolicited response from a reset
    pub(crate) fn select_unsolicited(&mut self, classes: EventClasses) {
        self.reset();
        self.event_buffer.select_by_class(classes, None);
    }

    /// Select what a header asks for
    fn select_by_header(&mut self, header: ReadHeader) -> Iin2 {
        match header {
            ReadHeader::Class0 => self.static_db.select_class_zero(),
            ReadHeader::Static(target, range) => self.static_db.select(target, range),
            ReadHeader::Event(target, limit) => self.select_events(target, limit),
            ReadHeader::Attr(header) => self.attrs.select(header),
            ReadHeader::Iin(range) => self.static_db.select_iin(range),
            ReadHeader::Time => self.static_db.select_time(),
        }
    }

    /// Select the events a header asks for
    pub(crate) fn select_events(&mut self, target: EventTarget, limit: Option<usize>) -> Iin2 {
        match target {
            EventTarget::Class(class) => {
                self.event_buffer.select_by_class(class.into(), limit);
                Iin2::default()
            }
            EventTarget::Binary(v) => self.select_events_by_type::<BinaryInput>(v, limit),
            EventTarget::DoubleBitBinary(v) => {
                self.select_events_by_type::<DoubleBitBinaryInput>(v, limit)
            }
            EventTarget::BinaryOutputStatus(v) => {
                self.select_events_by_type::<BinaryOutputStatus>(v, limit)
            }
            EventTarget::Counter(v) => self.select_events_by_type::<Counter>(v, limit),
            EventTarget::FrozenCounter(v) => self.select_events_by_type::<FrozenCounter>(v, limit),
            EventTarget::Analog(v) => self.select_events_by_type::<AnalogInput>(v, limit),
            EventTarget::AnalogOutputStatus(v) => {
                self.select_events_by_type::<AnalogOutputStatus>(v, limit)
            }
            EventTarget::OctetString => self.select_events_by_type::<OctetString>(None, limit),
            // we know what it is, but don't support it
            EventTarget::FrozenAnalog(_) => Iin2::OBJECT_UNKNOWN,
        }
    }

    /// Select the events of a type, with IIN2.1 if the type has no points (TB2016-001)
    ///
    /// Events buffered for points that have since been removed are still reported,
    /// without an error. This is independent of how many events the header selected,
    /// because an earlier header in the same request may have selected them already.
    fn select_events_by_type<T>(
        &mut self,
        variation: Option<T::EventVariation>,
        limit: Option<usize>,
    ) -> Iin2
    where
        T: Family,
    {
        self.event_buffer.select_by_type::<T>(variation, limit);
        if !self.static_db.has_points::<T>() && !self.event_buffer.has_events::<T>() {
            Iin2::OBJECT_UNKNOWN
        } else {
            Iin2::default()
        }
    }

    pub(crate) fn discard_unselected_events(&mut self, classes: EventClasses) -> ClassCount {
        self.event_buffer.remove_unselected_by_class(classes)
    }

    pub(crate) fn add<T>(&mut self, index: u16, config: PointConfig<T>) -> bool
    where
        T: Family,
    {
        self.static_db.add(index, config)
    }

    pub(crate) fn remove<T>(&mut self, index: u16) -> bool
    where
        T: Family,
    {
        self.static_db.remove::<T>(index)
    }

    pub(crate) fn get<T>(&self, index: u16) -> Option<T>
    where
        T: Family,
    {
        self.static_db.get::<T>(index)
    }

    pub(crate) fn update_flags(
        &mut self,
        index: u16,
        flags_type: UpdateFlagsType,
        flags: Flags,
        time: Option<Time>,
        options: UpdateOptions,
    ) -> UpdateInfo {
        match flags_type {
            UpdateFlagsType::BinaryInput => {
                self.update_flags_by_type::<BinaryInput>(index, flags, time, options)
            }
            UpdateFlagsType::DoubleBitBinaryInput => {
                self.update_flags_by_type::<DoubleBitBinaryInput>(index, flags, time, options)
            }
            UpdateFlagsType::BinaryOutputStatus => {
                self.update_flags_by_type::<BinaryOutputStatus>(index, flags, time, options)
            }
            UpdateFlagsType::Counter => {
                self.update_flags_by_type::<Counter>(index, flags, time, options)
            }
            UpdateFlagsType::FrozenCounter => {
                self.update_flags_by_type::<FrozenCounter>(index, flags, time, options)
            }
            UpdateFlagsType::AnalogInput => {
                self.update_flags_by_type::<AnalogInput>(index, flags, time, options)
            }
            UpdateFlagsType::AnalogOutputStatus => {
                self.update_flags_by_type::<AnalogOutputStatus>(index, flags, time, options)
            }
        }
    }

    pub(crate) fn update_flags_by_type<T: UpdatableFlags>(
        &mut self,
        index: u16,
        flags: Flags,
        timestamp: Option<Time>,
        options: UpdateOptions,
    ) -> UpdateInfo {
        match self.static_db.get::<T>(index) {
            None => UpdateInfo::NoPoint,
            Some(mut x) => {
                x.update_flags(flags, timestamp);
                self.update::<T>(&x, index, options)
            }
        }
    }

    pub(crate) fn update<T>(&mut self, value: &T, index: u16, options: UpdateOptions) -> UpdateInfo
    where
        T: Family,
    {
        let (exists, event_data) = self.static_db.update(value, index, options);

        // if an event should be produced, insert it into the buffer
        if let Some((variation, class)) = event_data {
            // Overflow is handled in the event buffer
            return match self.event_buffer.insert(index, class, value, variation) {
                Ok(x) => UpdateInfo::Created(x),
                Err(InsertError::ClassMaxIsZero) => UpdateInfo::NoEvent,
                Err(InsertError::Overflow { created, discarded }) => {
                    UpdateInfo::Overflow { created, discarded }
                }
            };
        }

        if exists {
            UpdateInfo::NoEvent
        } else {
            UpdateInfo::NoPoint
        }
    }

    /// write events, then static data, then attributes, each only once the part before it is
    /// complete
    pub(crate) fn write_response_headers<L: ReadLog>(
        &mut self,
        cursor: &mut WriteCursor,
    ) -> ResponseInfo {
        let (num_events, progress) = self.write_events::<L>(cursor);
        let progress = progress
            .then(|| self.static_db.write(cursor))
            .then(|| self.attrs.write::<L>(cursor));

        ResponseInfo {
            has_events: num_events > 0,
            complete: progress == WriteProgress::Complete,
        }
    }

    /// write the selected events, returning how many and whether they all fit
    pub(crate) fn write_events<L: ReadLog>(
        &mut self,
        cursor: &mut WriteCursor,
    ) -> (usize, WriteProgress) {
        self.event_buffer.write_events::<L>(cursor)
    }
}
