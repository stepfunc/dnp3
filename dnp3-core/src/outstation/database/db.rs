// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use scursor::WriteCursor;

use super::details::attrs::map::SetMap;
use super::details::attrs::AttrHandler;
use super::details::event::buffer::{EventBuffer, InsertError};
use super::details::family::{Family, UpdatableFlags};
use super::details::range::static_db::{
    Deadband, FlagsDetector, OctetStringDetector, PointConfig, StaticDatabase, StaticUpdate,
};
use super::details::WriteProgress;
use super::{
    Add, AnalogInputConfig, AnalogOutputStatusConfig, AttrDefError, BinaryInputConfig,
    BinaryOutputStatusConfig, ClassZeroConfig, CounterConfig, DatabaseConfig,
    DoubleBitBinaryInputConfig, EventBufferConfig, EventClass, EventOctetStringVariation,
    EventsInfo, FrozenCounterConfig, Get, OctetStringConfig, Remove, ResponseInfo,
    StaticOctetStringVariation, Update, UpdateFlags, UpdateFlagsType, UpdateInfo, UpdateOptions,
};
use crate::app::attr::{AttrProp, OwnedAttribute};
use crate::app::measurement::*;
use crate::app::parse::parser::HeaderCollection;
use crate::app::{EventClasses, Iin2};
use crate::outstation::database::assign::Assignments;
use crate::outstation::database::read::{DeviceValues, EventTarget, ReadHeader};
use crate::outstation::read_log::{ReadLog, Tracing};
use crate::outstation::{BufferState, ClassCount};

/// The points, events and attributes of an outstation
///
/// Create one with [`Self::new`] and add its points, then build an outstation over it, or over a
/// [`DatabaseAccess`] that shares it.
pub struct Database {
    static_db: StaticDatabase,
    event_buffer: EventBuffer,
    attrs: AttrHandler,
}

impl core::fmt::Debug for Database {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Database").finish_non_exhaustive()
    }
}

impl Database {
    /// An empty database configured by `config`
    pub fn new(config: DatabaseConfig) -> Self {
        Self::create(
            config.max_read_selection,
            config.class_zero,
            config.event_buffer_config,
        )
    }

    /// A database selecting up to `max_read_selection` headers per READ, which isn't raised to the
    /// minimum
    pub(crate) fn create(
        max_read_selection: u16,
        class_zero_config: ClassZeroConfig,
        config: EventBufferConfig,
    ) -> Self {
        Self {
            static_db: StaticDatabase::new(max_read_selection, class_zero_config),
            event_buffer: EventBuffer::new(config),
            attrs: AttrHandler::new(AttrHandler::MAX_SELECTED),
        }
    }

    /// Define an attribute that will be exposed to the master
    pub fn define_attr(
        &mut self,
        prop: AttrProp,
        attr: OwnedAttribute,
    ) -> Result<(), AttrDefError> {
        self.attrs
            .get_attr_map()
            .define(prop, attr)
            .map_err(AttrDefError::from)
    }

    /// Discard the buffered events of `classes` that no response in progress has selected,
    /// returning how many of each class it discarded
    ///
    /// Discarded events are lost: they aren't reported, and no confirm callback is called for
    /// them. This is for integrations that must drop undelivered data on disconnect; standard
    /// outstations don't use it.
    ///
    /// ```no_run
    /// use dnp3_core::app::EventClasses;
    /// use dnp3_core::outstation::database::DatabaseAccess;
    ///
    /// fn discard_class_2<D: DatabaseAccess>(database: &mut D) {
    ///     database.with_database(|db| db.discard_unselected_events(EventClasses::new(false, true, false)));
    /// }
    /// ```
    pub fn discard_unselected_events(&mut self, classes: EventClasses) -> ClassCount {
        self.event_buffer.remove_unselected_by_class(classes)
    }

    /// The number of object headers a READ may select, which a held READ also holds
    pub(crate) fn max_read_selection(&self) -> usize {
        self.static_db.selection_capacity()
    }

    /// Start the selection for a READ from a reset, so that it never inherits what an earlier
    /// selection left selected or written
    ///
    /// The internal indications it reports are `device`'s, with the events' bits as they are
    /// now: the overflow is only peeked, since the response's header reports it.
    ///
    /// Only an admitted READ is selected, so its work is bounded by its admission
    pub(crate) fn select_read(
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
        self.attrs.log_refused::<Tracing>();
        iin2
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

    /// Write events, then static data, then attributes, each only once the part before it is
    /// complete
    pub(crate) fn write_response_headers(&mut self, cursor: &mut WriteCursor) -> ResponseInfo {
        let (num_events, progress) = self.write_events::<Tracing>(cursor);
        let progress = progress
            .then(|| self.static_db.write(cursor))
            .then(|| self.attrs.write::<Tracing>(cursor));

        ResponseInfo {
            has_events: num_events > 0,
            complete: progress == WriteProgress::Complete,
        }
    }

    /// Select the unsolicited events of `classes` from a reset and write them, returning how many it
    /// wrote and whether they all fit
    pub(crate) fn write_unsolicited<L: ReadLog>(
        &mut self,
        classes: EventClasses,
        cursor: &mut WriteCursor,
    ) -> (usize, WriteProgress) {
        self.reset();
        self.event_buffer.select_by_class(classes, None);
        self.write_events::<L>(cursor)
    }

    /// Write the selected events, returning how many and whether they all fit
    pub(crate) fn write_events<L: ReadLog>(
        &mut self,
        cursor: &mut WriteCursor,
    ) -> (usize, WriteProgress) {
        self.event_buffer.write_events::<L>(cursor)
    }

    /// The classes with unwritten events and the overflow, for a response being published
    ///
    /// Reporting the overflow can end it: a dropped event can leave an overflow with no class
    /// full, which then lasts until one response carries it.
    pub(crate) fn events_info_for_response(&mut self) -> EventsInfo {
        EventsInfo {
            unwritten_classes: self.unwritten_classes(),
            is_overflown: self.report_overflow(),
        }
    }

    pub(crate) fn unwritten_classes(&self) -> EventClasses {
        self.event_buffer.unwritten_classes()
    }

    /// The number of events in `classes` that no response awaiting a confirm carries
    pub(crate) fn unwritten_events(&self, classes: EventClasses) -> usize {
        self.event_buffer.unwritten_events(classes)
    }

    /// Whether the buffer has overflowed, for a response that reports it, which can end it
    pub(crate) fn report_overflow(&mut self) -> bool {
        self.event_buffer.report_overflow()
    }

    /// Clear the events a confirmed response carried, calling `cleared` with each event's id, and
    /// return the events that remain
    pub(crate) fn clear_written_events<F: FnMut(u64)>(&mut self, cleared: F) -> BufferState {
        self.event_buffer.clear_written(cleared)
    }

    pub(crate) fn reset(&mut self) {
        self.static_db.reset();
        self.event_buffer.reset();
        self.attrs.reset();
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

    pub(crate) fn set_analog_deadband(&mut self, index: u16, deadband: f64) -> Option<f64> {
        self.static_db.set_analog_deadband(index, deadband)
    }

    pub(crate) fn get_attr_map(&mut self) -> &mut SetMap {
        self.attrs.get_attr_map()
    }

    fn update_flags_by_type<T: UpdatableFlags>(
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
                self.update(index, &x, options)
            }
        }
    }

    /// The event buffer, which the no-panic check drives directly
    #[cfg(all(test, dnp3_no_panic))]
    pub(crate) fn event_buffer(&mut self) -> &mut EventBuffer {
        &mut self.event_buffer
    }
}

/// Access to an outstation's database from a callback, a transaction, or user code
///
/// Callbacks that change the database, such as
/// [`OutstationApplication::operate_crob`](crate::outstation::OutstationApplication::operate_crob),
/// receive it as `&mut impl DatabaseAccess`, so a helper written against this trait works there
/// and on a [`Database`].
///
/// An access an outstation is built with must reach the same database for the outstation's life.
pub trait DatabaseAccess {
    /// Run `func` with exclusive access to the database
    fn with_database<R>(&mut self, func: impl FnOnce(&mut Database) -> R) -> R;
}

impl DatabaseAccess for Database {
    fn with_database<R>(&mut self, func: impl FnOnce(&mut Database) -> R) -> R {
        func(self)
    }
}

impl UpdateFlags for Database {
    fn update_flags(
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
}

impl<T: Family> Update<T> for Database {
    fn update(&mut self, index: u16, value: &T, options: UpdateOptions) -> UpdateInfo {
        let (variation, class) = match self.static_db.update(value, index, options) {
            StaticUpdate::NoPoint => return UpdateInfo::NoPoint,
            StaticUpdate::NoEvent => return UpdateInfo::NoEvent,
            StaticUpdate::Event(variation, class) => (variation, class),
        };
        // Overflow is handled in the event buffer
        match self.event_buffer.insert(index, class, value, variation) {
            Ok(x) => UpdateInfo::Created(x),
            Err(InsertError::ClassMaxIsZero) => UpdateInfo::NoEvent,
            Err(InsertError::Overflow { created, discarded }) => {
                UpdateInfo::Overflow { created, discarded }
            }
        }
    }
}

impl Add<BinaryInputConfig> for Database {
    fn add(&mut self, index: u16, class: Option<EventClass>, config: BinaryInputConfig) -> bool {
        let config =
            PointConfig::<BinaryInput>::new(class, FlagsDetector {}, config.s_var, config.e_var);
        self.static_db.add(index, config)
    }
}

impl Add<DoubleBitBinaryInputConfig> for Database {
    fn add(
        &mut self,
        index: u16,
        class: Option<EventClass>,
        config: DoubleBitBinaryInputConfig,
    ) -> bool {
        let config = PointConfig::<DoubleBitBinaryInput>::new(
            class,
            FlagsDetector {},
            config.s_var,
            config.e_var,
        );
        self.static_db.add(index, config)
    }
}

impl Add<BinaryOutputStatusConfig> for Database {
    fn add(
        &mut self,
        index: u16,
        class: Option<EventClass>,
        config: BinaryOutputStatusConfig,
    ) -> bool {
        let config = PointConfig::<BinaryOutputStatus>::new(
            class,
            FlagsDetector {},
            config.s_var,
            config.e_var,
        );
        self.static_db.add(index, config)
    }
}

impl Add<CounterConfig> for Database {
    fn add(&mut self, index: u16, class: Option<EventClass>, config: CounterConfig) -> bool {
        let config = PointConfig::<Counter>::new(
            class,
            Deadband::new(config.deadband),
            config.s_var,
            config.e_var,
        );
        self.static_db.add(index, config)
    }
}

impl Add<FrozenCounterConfig> for Database {
    fn add(&mut self, index: u16, class: Option<EventClass>, config: FrozenCounterConfig) -> bool {
        let config = PointConfig::<FrozenCounter>::new(
            class,
            Deadband::new(config.deadband),
            config.s_var,
            config.e_var,
        );
        self.static_db.add(index, config)
    }
}

impl Add<AnalogInputConfig> for Database {
    fn add(&mut self, index: u16, class: Option<EventClass>, config: AnalogInputConfig) -> bool {
        let deadband = Deadband::from(config.deadband);
        let config = PointConfig::<AnalogInput>::new(class, deadband, config.s_var, config.e_var);
        self.static_db.add(index, config)
    }
}

impl Add<AnalogOutputStatusConfig> for Database {
    fn add(
        &mut self,
        index: u16,
        class: Option<EventClass>,
        config: AnalogOutputStatusConfig,
    ) -> bool {
        let deadband = Deadband::from(config.deadband);
        let config =
            PointConfig::<AnalogOutputStatus>::new(class, deadband, config.s_var, config.e_var);
        self.static_db.add(index, config)
    }
}

impl Add<OctetStringConfig> for Database {
    fn add(&mut self, index: u16, class: Option<EventClass>, _config: OctetStringConfig) -> bool {
        let config = PointConfig::<OctetString>::new(
            class,
            OctetStringDetector,
            StaticOctetStringVariation,
            EventOctetStringVariation,
        );
        self.static_db.add(index, config)
    }
}

impl<T: Family> Remove<T> for Database {
    fn remove(&mut self, index: u16) -> bool {
        self.static_db.remove::<T>(index)
    }
}

impl<T: Family> Get<T> for Database {
    fn get(&self, index: u16) -> Option<T> {
        self.static_db.get::<T>(index)
    }
}
