// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::measurement::*;
use crate::app::parse::parser::HeaderCollection;
use crate::app::EventClasses;
use crate::app::Iin2;
use crate::outstation::database::details::budget::OverBudget;
use crate::outstation::database::details::range::static_db::{
    Deadband, FlagsDetector, OctetStringDetector, PointConfig,
};
use crate::outstation::database::read::{DeviceObjects, ReadHeaders, ReadSelection};
use crate::outstation::read_log::{ReadLog, Tracing};

use crate::app::attr::{AttrProp, OwnedAttribute};
use crate::outstation::ClassCount;
use scursor::WriteCursor;

use super::details;
use super::details::WriteProgress;
use super::{
    Add, AnalogInputConfig, AnalogOutputStatusConfig, AttrDefError, BinaryInputConfig,
    BinaryOutputStatusConfig, ClassZeroConfig, CounterConfig, DatabaseConfig,
    DoubleBitBinaryInputConfig, EventBufferConfig, EventClass, EventOctetStringVariation,
    EventsInfo, FrozenCounterConfig, Get, OctetStringConfig, Remove, ResponseInfo,
    StaticOctetStringVariation, Update, UpdateFlags, UpdateFlagsType, UpdateInfo, UpdateOptions,
};

/// The points, events and attributes of an outstation
///
/// Create one with [`Self::new`] and add its points, then build an outstation over it, or over a
/// [`DatabaseAccess`] that shares it.
pub struct Database {
    pub(crate) inner: details::database::Database,
    max_read_selection: u16,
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
            inner: details::database::Database::new(max_read_selection, class_zero_config, config),
            max_read_selection,
        }
    }

    /// The number of object headers a READ may select, which a deferred READ also holds
    pub(crate) fn max_read_selection(&self) -> u16 {
        self.max_read_selection
    }

    /// The classes with unwritten events and the overflow, for a response being published
    ///
    /// Reporting the overflow can end it: a dropped event can leave an overflow with no class
    /// full, which then lasts until one response carries it.
    pub(crate) fn events_info_for_response(&mut self) -> EventsInfo {
        EventsInfo {
            unwritten_classes: self.inner.unwritten_classes(),
            is_overflown: self.inner.report_overflow(),
        }
    }

    /// Select what the supported headers of a READ ask for, returning the IIN2 bits of those it
    /// can't select. [`ReadHeaders::finish`] gives the bits of the unsupported ones.
    pub(crate) fn select(&mut self, headers: &mut ReadHeaders<'_>) -> Iin2 {
        self.inner
            .select_read::<Tracing>(headers.map(|(header, _read_with)| header))
    }

    /// Write the next fragment of a READ response: its events, then the outstation's own objects
    /// in `device` that no fragment has carried, then its static data and attributes
    pub(crate) fn write_response_headers(
        &mut self,
        cursor: &mut WriteCursor,
        device: &mut DeviceObjects,
    ) -> ResponseInfo {
        self.inner.write_response_headers::<Tracing>(cursor, device)
    }

    /// Select the unsolicited events of `classes` and write them, returning how many it wrote and
    /// whether they all fit
    pub(crate) fn write_unsolicited<L: ReadLog>(
        &mut self,
        classes: EventClasses,
        cursor: &mut WriteCursor,
    ) -> (usize, WriteProgress) {
        self.inner.select_unsolicited(classes);
        self.inner.write_events::<L>(cursor)
    }

    /// The number of events in `classes` that no response awaiting a confirm carries
    pub(crate) fn unwritten_events(&self, classes: EventClasses) -> usize {
        self.inner.unwritten_events(classes)
    }

    pub(crate) fn reset(&mut self) {
        self.inner.reset()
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
        self.inner.discard_unselected_events(classes)
    }

    /// Define an attribute that will be exposed to the master
    pub fn define_attr(
        &mut self,
        prop: AttrProp,
        attr: OwnedAttribute,
    ) -> Result<(), AttrDefError> {
        self.inner
            .get_attr_map()
            .define(prop, attr)
            .map_err(AttrDefError::from)
    }
}

/// Admit a READ's headers against the budget of `db`, counting the records they name if any
/// does, and select them, in one access, returning the IIN2 bits of the headers it can't select
/// and of those READ doesn't support, and the outstation's own objects it asks for, or why it
/// wasn't admitted, in which case nothing is selected
///
/// Only admission and the selection hold the database lock: the rest of the headers are drained,
/// and the unsupported ones logged, after it's released.
pub(crate) fn select_read<D: DatabaseAccess>(
    db: &mut D,
    headers: &HeaderCollection,
    names_records: bool,
) -> Result<ReadSelection, OverBudget> {
    let mut read = ReadHeaders::new(headers);
    let selected = db.with_database(|db| {
        if names_records {
            db.inner.admit(headers)?;
        }
        Ok(db.select(&mut read))
    })?;
    let selection = read.finish::<Tracing>();
    Ok(ReadSelection {
        iin2: selected | selection.iin2,
        ..selection
    })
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
        self.inner
            .update_flags(index, flags_type, flags, time, options)
    }
}

impl Update<BinaryInput> for Database {
    fn update(&mut self, index: u16, value: &BinaryInput, options: UpdateOptions) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<DoubleBitBinaryInput> for Database {
    fn update(
        &mut self,
        index: u16,
        value: &DoubleBitBinaryInput,
        options: UpdateOptions,
    ) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<BinaryOutputStatus> for Database {
    fn update(
        &mut self,
        index: u16,
        value: &BinaryOutputStatus,
        options: UpdateOptions,
    ) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<Counter> for Database {
    fn update(&mut self, index: u16, value: &Counter, options: UpdateOptions) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<FrozenCounter> for Database {
    fn update(&mut self, index: u16, value: &FrozenCounter, options: UpdateOptions) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<AnalogInput> for Database {
    fn update(&mut self, index: u16, value: &AnalogInput, options: UpdateOptions) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<AnalogOutputStatus> for Database {
    fn update(
        &mut self,
        index: u16,
        value: &AnalogOutputStatus,
        options: UpdateOptions,
    ) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<OctetString> for Database {
    fn update(&mut self, index: u16, value: &OctetString, options: UpdateOptions) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Add<BinaryInputConfig> for Database {
    fn add(&mut self, index: u16, class: Option<EventClass>, config: BinaryInputConfig) -> bool {
        let config =
            PointConfig::<BinaryInput>::new(class, FlagsDetector {}, config.s_var, config.e_var);
        self.inner.add(index, config)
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
        self.inner.add(index, config)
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
        self.inner.add(index, config)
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
        self.inner.add(index, config)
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
        self.inner.add(index, config)
    }
}

impl Add<AnalogInputConfig> for Database {
    fn add(&mut self, index: u16, class: Option<EventClass>, config: AnalogInputConfig) -> bool {
        let deadband = Deadband::from(config.deadband);
        let config = PointConfig::<AnalogInput>::new(class, deadband, config.s_var, config.e_var);
        self.inner.add(index, config)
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
        self.inner.add(index, config)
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
        self.inner.add(index, config)
    }
}

impl Remove<BinaryInput> for Database {
    fn remove(&mut self, index: u16) -> bool {
        self.inner.remove::<BinaryInput>(index)
    }
}

impl Remove<DoubleBitBinaryInput> for Database {
    fn remove(&mut self, index: u16) -> bool {
        self.inner.remove::<DoubleBitBinaryInput>(index)
    }
}

impl Remove<BinaryOutputStatus> for Database {
    fn remove(&mut self, index: u16) -> bool {
        self.inner.remove::<BinaryOutputStatus>(index)
    }
}

impl Remove<Counter> for Database {
    fn remove(&mut self, index: u16) -> bool {
        self.inner.remove::<Counter>(index)
    }
}

impl Remove<FrozenCounter> for Database {
    fn remove(&mut self, index: u16) -> bool {
        self.inner.remove::<FrozenCounter>(index)
    }
}

impl Remove<AnalogInput> for Database {
    fn remove(&mut self, index: u16) -> bool {
        self.inner.remove::<AnalogInput>(index)
    }
}

impl Remove<AnalogOutputStatus> for Database {
    fn remove(&mut self, index: u16) -> bool {
        self.inner.remove::<AnalogOutputStatus>(index)
    }
}

impl Remove<OctetString> for Database {
    fn remove(&mut self, index: u16) -> bool {
        self.inner.remove::<OctetString>(index)
    }
}

impl Get<BinaryInput> for Database {
    fn get(&self, index: u16) -> Option<BinaryInput> {
        self.inner.get::<BinaryInput>(index)
    }
}

impl Get<DoubleBitBinaryInput> for Database {
    fn get(&self, index: u16) -> Option<DoubleBitBinaryInput> {
        self.inner.get::<DoubleBitBinaryInput>(index)
    }
}

impl Get<BinaryOutputStatus> for Database {
    fn get(&self, index: u16) -> Option<BinaryOutputStatus> {
        self.inner.get::<BinaryOutputStatus>(index)
    }
}

impl Get<Counter> for Database {
    fn get(&self, index: u16) -> Option<Counter> {
        self.inner.get::<Counter>(index)
    }
}

impl Get<FrozenCounter> for Database {
    fn get(&self, index: u16) -> Option<FrozenCounter> {
        self.inner.get::<FrozenCounter>(index)
    }
}

impl Get<AnalogInput> for Database {
    fn get(&self, index: u16) -> Option<AnalogInput> {
        self.inner.get::<AnalogInput>(index)
    }
}

impl Get<AnalogOutputStatus> for Database {
    fn get(&self, index: u16) -> Option<AnalogOutputStatus> {
        self.inner.get::<AnalogOutputStatus>(index)
    }
}

impl Get<OctetString> for Database {
    fn get(&self, index: u16) -> Option<OctetString> {
        self.inner.get::<OctetString>(index)
    }
}
