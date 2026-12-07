// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::measurement::*;
use crate::app::parse::parser::HeaderCollection;
use crate::app::EventClasses;
use crate::app::Iin2;
use crate::outstation::database::details::range::static_db::{
    Deadband, FlagsDetector, OctetStringDetector, PointConfig,
};
use crate::outstation::database::read::ReadHeaders;
use crate::outstation::read_log::Tracing;

use crate::app::attr::{AttrProp, OwnedAttribute};
use crate::outstation::ClassCount;
use scursor::WriteCursor;

use super::details;
use super::{
    Add, AnalogInputConfig, AnalogOutputStatusConfig, AttrDefError, BinaryInputConfig,
    BinaryOutputStatusConfig, ClassZeroConfig, CounterConfig, DatabaseConfig,
    DoubleBitBinaryInputConfig, EventBufferConfig, EventClass, EventOctetStringVariation,
    EventsInfo, FrozenCounterConfig, Get, OctetStringConfig, Remove, ResponseInfo,
    StaticOctetStringVariation, Update, UpdateFlags, UpdateFlagsType, UpdateInfo, UpdateOptions,
};

/// The points, events and attributes of an outstation
///
/// A [`Database`] creates it from a [`DatabaseConfig`] and lends it, to add its points, and the
/// outstation then accesses it through a [`DatabaseAccess`], such as a handle that other tasks
/// change it through in transactions. It has no public constructor, so a transaction can't
/// replace the outstation's database with another.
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
    /// An empty database, configured by `config`: fill it, then hand it to an outstation in a
    /// [`PreparedDatabase`], or share it through another [`DatabaseAccess`]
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
        warn_output_status_events_outside_class_zero(&class_zero_config, &config);
        Self {
            inner: details::database::Database::new(max_read_selection, class_zero_config, config),
            max_read_selection,
        }
    }

    /// The number of object headers a READ may select, which a deferred READ also holds
    pub(crate) fn max_read_selection(&self) -> u16 {
        self.max_read_selection
    }

    pub(crate) fn get_events_info(&self) -> EventsInfo {
        EventsInfo {
            unwritten_classes: self.inner.unwritten_classes(),
            is_overflown: self.inner.is_overflown(),
        }
    }

    /// Select what the supported headers of a READ ask for, returning the IIN2 bits of those it
    /// can't select. [`ReadHeaders::finish`] gives the bits of the unsupported ones.
    pub(crate) fn select(&mut self, headers: &mut ReadHeaders<'_>) -> Iin2 {
        self.inner
            .select_read::<Tracing>(headers.map(|(header, _read_with)| header))
    }

    pub(crate) fn write_response_headers(&mut self, cursor: &mut WriteCursor) -> ResponseInfo {
        self.inner.write_response_headers::<Tracing>(cursor)
    }

    /// Select the unsolicited events of `classes` and write them, returning how many it wrote
    pub(crate) fn write_unsolicited(
        &mut self,
        classes: EventClasses,
        cursor: &mut WriteCursor,
    ) -> usize {
        let count = self.inner.select_unsolicited(classes);
        if count == 0 {
            return 0;
        }
        self.inner.write_events_only(cursor)
    }

    pub(crate) fn reset(&mut self) {
        self.inner.reset()
    }

    /// Discard undelivered events of the given classes from the event buffer.
    ///
    /// Only events that are NOT part of an in-flight response/confirm exchange are
    /// removed. Returns the number of events discarded on a per-class basis; classes
    /// not selected for discard always report zero.
    ///
    /// This is a lossy operation outside normal event-delivery semantics. Discarded
    /// events are gone; they are not re-reported and no confirmation callback fires
    /// for them. Discarding may also clear the event buffer overflow (IIN 2.3) flag
    /// if it frees enough space. Intended only for specialized integrations that must
    /// drop undelivered data on disconnect. Standard outstations should not use it.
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

/// Warn about output status types left out of class 0 whose events are still buffered: an
/// outstation that leaves g10 or g40 out of class 0 must not report g11 or g42 events in class
/// polls (TB2016-003b, Table 12-49, note i)
fn warn_output_status_events_outside_class_zero(
    class_zero: &ClassZeroConfig,
    events: &EventBufferConfig,
) {
    if !class_zero.binary_output_status && events.max_binary_output_status > 0 {
        tracing::warn!(
            "binary output status is left out of class 0, but its events (g11) are buffered; set max_binary_output_status to 0"
        );
    }
    if !class_zero.analog_output_status && events.max_analog_output_status > 0 {
        tracing::warn!(
            "analog output status is left out of class 0, but its events (g42) are buffered; set max_analog_output_status to 0"
        );
    }
}

/// A database ready for an outstation: its access, and the limit on the headers a READ selects,
/// read through that access when it was prepared, so building the outstation never waits on it
pub struct PreparedDatabase<D> {
    database: D,
    max_read_selection: u16,
}

impl<D> core::fmt::Debug for PreparedDatabase<D> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PreparedDatabase")
            .field("max_read_selection", &self.max_read_selection)
            .finish_non_exhaustive()
    }
}

impl<D: DatabaseAccess> PreparedDatabase<D> {
    /// The database `database` reaches, such as a [`Database`] itself, or a shared access that
    /// other tasks also reach. It reads the limit on the headers a READ selects through that
    /// access, once, so building the outstation never takes it: the access must reach the same
    /// database for the outstation's life, as [`DatabaseAccess`] says
    pub fn new(mut database: D) -> Self {
        let max_read_selection = database.with_database(|db| db.max_read_selection());
        Self {
            database,
            max_read_selection,
        }
    }
}

impl<D> PreparedDatabase<D> {
    /// The access to the database, and its limit on the headers a READ selects
    pub(crate) fn into_parts(self) -> (D, u16) {
        (self.database, self.max_read_selection)
    }
}

/// Select a READ's headers in `db`, returning the IIN2 bits of the headers it can't select and of
/// those READ doesn't support
///
/// Only the selection holds the database lock: the rest of the headers are drained, and the
/// unsupported ones logged, after it's released.
pub(crate) fn select_read<D: DatabaseAccess>(db: &mut D, headers: &HeaderCollection) -> Iin2 {
    let mut headers = ReadHeaders::new(headers);
    let selected = db.with_database(|db| db.select(&mut headers));
    selected | headers.finish::<Tracing>()
}

/// Access to an outstation's database from a callback, a transaction, or user code
///
/// Callbacks that change the database, such as
/// [`OutstationApplication::operate_crob`](crate::outstation::OutstationApplication::operate_crob),
/// receive it as `&mut impl DatabaseAccess`, so a helper written against this trait works there,
/// on a [`Database`] lent by a transaction, and on whatever else gives access to the database.
///
/// An access an outstation is built with must reach one database for the outstation's life: the
/// outstation keeps what it read from it when it was prepared, such as the limit on the headers a
/// READ selects. Swapping the database for another behind it isn't detected, though nothing
/// panics: the outstation goes on with the limits it read.
pub trait DatabaseAccess {
    /// Run `func` with exclusive access to the database
    ///
    /// The closure can't await, so no lock is held across an await.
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
