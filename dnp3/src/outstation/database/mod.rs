// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

pub use config::*;
use details::event::buffer::EventType;
use details::range::static_db::{Deadband, FlagsDetector, OctetStringDetector, PointConfig};
pub use variations::*;

use crate::app::measurement::*;
use crate::app::parse::parser::HeaderCollection;
use crate::app::Iin2;
use crate::master::EventClasses;
use crate::outstation::database::read::ReadHeaders;
use crate::outstation::read_log::Tracing;

use crate::app::attr::{AttrProp, AttrSet, BadAttribute, OwnedAttribute, TypeError};
use crate::outstation::ClassCount;
use scursor::WriteCursor;

/// the assignments of an ASSIGN_CLASS request
pub(crate) mod assign;
#[cfg(test)]
mod budget_tests;
mod config;
/// the database internals, which the outstation and the no-panic harness use
pub(crate) mod details;
#[cfg(test)]
mod family_tests;
#[cfg(test)]
mod fragment_tests;
#[cfg(test)]
mod membership_tests;
/// read headers
pub(crate) mod read;
#[cfg(test)]
mod read_header_tests;
/// the static and event variation enums, generated from the codegen model
mod variations;

/// Controls how events are processed when updating values in the database
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum EventMode {
    /// Detect events in a type dependent fashion. This is the default mode that should be used.
    Detect,
    /// Produce an event whether the value has changed or not
    Force,
    /// Never produce an event regardless of change
    Suppress,
}

/// Event class (1/2/3) assignment
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum EventClass {
    /// Class 1 data per the protocol specification
    Class1,
    /// Class 2 data per the protocol specification
    Class2,
    /// Class 3 data per the protocol specification
    Class3,
}

/// Controls which types are reported during a class 0 READ
///
/// [`ClassZeroConfig::default`] reports every type except Octet Strings, for conformance to the
/// standard; the setters change one type each.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct ClassZeroConfig {
    pub(crate) binary: bool,
    pub(crate) double_bit_binary: bool,
    pub(crate) binary_output_status: bool,
    pub(crate) counter: bool,
    pub(crate) frozen_counter: bool,
    pub(crate) analog: bool,
    pub(crate) analog_output_status: bool,
    pub(crate) octet_string: bool,
}

impl ClassZeroConfig {
    /// Report Binary Inputs in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn binary(self, value: bool) -> Self {
        Self {
            binary: value,
            ..self
        }
    }

    /// Report Double-bit Binary Inputs in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn double_bit_binary(self, value: bool) -> Self {
        Self {
            double_bit_binary: value,
            ..self
        }
    }

    /// Report Binary Output Status points in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn binary_output_status(self, value: bool) -> Self {
        Self {
            binary_output_status: value,
            ..self
        }
    }

    /// Report Counters in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn counter(self, value: bool) -> Self {
        Self {
            counter: value,
            ..self
        }
    }

    /// Report Frozen Counters in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn frozen_counter(self, value: bool) -> Self {
        Self {
            frozen_counter: value,
            ..self
        }
    }

    /// Report Analog Inputs in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn analog(self, value: bool) -> Self {
        Self {
            analog: value,
            ..self
        }
    }

    /// Report Analog Output Status points in Class 0 READ requests (default: `true`)
    #[must_use]
    pub fn analog_output_status(self, value: bool) -> Self {
        Self {
            analog_output_status: value,
            ..self
        }
    }

    /// Report Octet Strings in Class 0 READ requests (default: `false`)
    #[must_use]
    pub fn octet_string(self, value: bool) -> Self {
        Self {
            octet_string: value,
            ..self
        }
    }
}

impl Default for ClassZeroConfig {
    fn default() -> Self {
        Self {
            binary: true,
            double_bit_binary: true,
            binary_output_status: true,
            counter: true,
            frozen_counter: true,
            analog: true,
            analog_output_status: true,
            octet_string: false,
        }
    }
}

/// How a [`Database`] buffers events, which points it reports in class 0, and how many object
/// headers a READ may select
///
/// Built with [`DatabaseConfig::new`] and consuming setters for everything that has a default.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct DatabaseConfig {
    pub(crate) event_buffer_config: EventBufferConfig,
    pub(crate) class_zero: ClassZeroConfig,
    pub(crate) max_read_selection: u16,
}

impl DatabaseConfig {
    /// Default, and minimum, number of object headers a READ request may select
    pub const DEFAULT_MAX_READ_SELECTION: u16 = 64;

    /// A database that buffers events as `event_buffer_config` says
    pub fn new(event_buffer_config: EventBufferConfig) -> Self {
        Self {
            event_buffer_config,
            class_zero: ClassZeroConfig::default(),
            max_read_selection: Self::DEFAULT_MAX_READ_SELECTION,
        }
    }

    /// The point types reported in class 0 (default: [`ClassZeroConfig::default`])
    #[must_use]
    pub fn class_zero(self, value: ClassZeroConfig) -> Self {
        Self {
            class_zero: value,
            ..self
        }
    }

    /// Limits the selections or headers processed in a READ request (default and minimum:
    /// [`DatabaseConfig::DEFAULT_MAX_READ_SELECTION`]); a smaller value is raised to the minimum
    ///
    /// Internally, this controls the size of pre-allocated buffers used to process requests.
    ///
    /// A READ processed right away counts only the static selections it makes: one per static
    /// header that selects points, and one per class 0 type that has points. Event headers,
    /// and headers that select nothing, don't count. A READ that arrives while the outstation
    /// waits for an unsolicited confirm is held as pending, and holding it counts each header
    /// that parses, event headers included.
    ///
    /// Past the limit, further selections or headers are ignored, the rest are answered, and
    /// the response sets the PARAMETER_ERROR IIN bit. Device attributes (group 0) have a
    /// separate, fixed limit of 32 selections per READ.
    ///
    /// Independent of this limit, a READ whose selection visits more points, events or attribute
    /// sets than a fixed multiple of the database is answered with PARAMETER_ERROR and no
    /// objects.
    #[must_use]
    pub fn max_read_selection(self, value: u16) -> Self {
        Self {
            max_read_selection: value.max(Self::DEFAULT_MAX_READ_SELECTION),
            ..self
        }
    }
}

/// Maximum number of events for each type.
///
/// A value of zero means that events will not be buffered for that type. Start from
/// [`EventBufferConfig::all_types`] or [`EventBufferConfig::no_events`] and change single types
/// with the setters.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct EventBufferConfig {
    pub(crate) max_binary: u16,
    pub(crate) max_double_binary: u16,
    pub(crate) max_binary_output_status: u16,
    pub(crate) max_counter: u16,
    pub(crate) max_frozen_counter: u16,
    pub(crate) max_analog: u16,
    pub(crate) max_analog_output_status: u16,
    pub(crate) max_octet_string: u16,
}

impl EventBufferConfig {
    /// initialize with the same maximum values for all types
    pub fn all_types(max: u16) -> Self {
        Self {
            max_binary: max,
            max_double_binary: max,
            max_binary_output_status: max,
            max_counter: max,
            max_frozen_counter: max,
            max_analog: max,
            max_analog_output_status: max,
            max_octet_string: max,
        }
    }

    /// initialize the configuration to support no events
    pub fn no_events() -> Self {
        Self::all_types(0)
    }

    /// Maximum number of binary input events (g2)
    #[must_use]
    pub fn max_binary(self, value: u16) -> Self {
        Self {
            max_binary: value,
            ..self
        }
    }

    /// Maximum number of double bit binary input events (g4)
    #[must_use]
    pub fn max_double_binary(self, value: u16) -> Self {
        Self {
            max_double_binary: value,
            ..self
        }
    }

    /// Maximum number of binary output status events (g11)
    #[must_use]
    pub fn max_binary_output_status(self, value: u16) -> Self {
        Self {
            max_binary_output_status: value,
            ..self
        }
    }

    /// Maximum number of counter events (g22)
    #[must_use]
    pub fn max_counter(self, value: u16) -> Self {
        Self {
            max_counter: value,
            ..self
        }
    }

    /// Maximum number of frozen counter events (g23)
    #[must_use]
    pub fn max_frozen_counter(self, value: u16) -> Self {
        Self {
            max_frozen_counter: value,
            ..self
        }
    }

    /// Maximum number of analog events (g32)
    #[must_use]
    pub fn max_analog(self, value: u16) -> Self {
        Self {
            max_analog: value,
            ..self
        }
    }

    /// Maximum number of analog output status events (g42)
    #[must_use]
    pub fn max_analog_output_status(self, value: u16) -> Self {
        Self {
            max_analog_output_status: value,
            ..self
        }
    }

    /// Maximum number of octet string events (g111)
    #[must_use]
    pub fn max_octet_string(self, value: u16) -> Self {
        Self {
            max_octet_string: value,
            ..self
        }
    }

    fn max_events(&self) -> usize {
        EventType::ALL
            .into_iter()
            .fold(0, |sum, t| sum.saturating_add(t.max(self)))
    }
}

pub(crate) struct ResponseInfo {
    /// true if the written response contains events
    pub(crate) has_events: bool,
    /// true if all selected data has been written (FIN == 1)
    pub(crate) complete: bool,
}

pub(crate) struct EventsInfo {
    /// which classes have unwritten events
    pub(crate) unwritten_classes: EventClasses,
    /// True if an overflow occurred
    pub(crate) is_overflown: bool,
}

/// Options that control how the update is performed. 99% of the time
/// the default() method should be used to initialize this struct. Very
/// few applications need to use the other options.
#[derive(Debug, Copy, Clone)]
pub struct UpdateOptions {
    /// optionally bypass updating the static_db (current value)
    update_static: bool,
    /// determines how/if an event is produced
    event_mode: EventMode,
}

impl UpdateOptions {
    /// fully specify custom UpdateOptions
    pub const fn new(update_static: bool, event_mode: EventMode) -> Self {
        Self {
            update_static,
            event_mode,
        }
    }

    /// options that will only update the static value in the database, but produce no events
    /// useful for setting a first value in the outstation during database initialization
    pub fn no_event() -> Self {
        Self {
            update_static: true,
            event_mode: EventMode::Suppress,
        }
    }

    /// Update the static value and automatically detect event. This is the default value.
    pub fn detect_event() -> Self {
        Self {
            update_static: true,
            event_mode: EventMode::Detect,
        }
    }
}

impl Default for UpdateOptions {
    fn default() -> Self {
        Self::detect_event()
    }
}

impl ResponseInfo {
    pub(crate) fn need_confirm(&self) -> bool {
        self.has_events || !self.complete
    }
}

/// Trait for adding a type to the database by index/class/configuration
///
/// Setting class to None means that the value will not produce events (static only).
/// The value is initialized to the default of 0.0/false with flags == RESTART.
pub trait Add<T> {
    /// Add a measurement to the database
    ///
    /// Returns false, leaving the database unchanged, if a point of this type already exists
    /// at the index
    ///
    /// A point added after a READ selected its range isn't part of that response, even if the
    /// response has fragments still to send. A later READ that selects the point reports it.
    fn add(&mut self, index: u16, class: Option<EventClass>, config: T) -> bool;
}

/// Trait for removing a type from the database
pub trait Remove<T> {
    /// Remove a type by index, return true of the value existed, false otherwise
    ///
    /// Note: this remove the static value and configuration only. Any previously
    /// buffered events will be reported normally
    ///
    /// A point removed while a READ response that selected it is being sent is left out of the
    /// static objects not yet written into a fragment.
    fn remove(&mut self, index: u16) -> bool;
}

/// Information about what occurred during a point update
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UpdateInfo {
    /// No point exists for this type and index
    NoPoint,
    /// The point exists, but the update did not create an event
    NoEvent,
    /// An event was created with this id
    Created(u64),
    /// An event was created with this id, but inserting it caused an overflow
    Overflow {
        /// Id of the event that was created
        created: u64,
        /// Id of the previously inserted event that was discarded
        discarded: u64,
    },
}

/// Trait for updating an existing value in the database
pub trait Update<T> {
    /// Update a value at a particular index. The options control
    /// how static/event data is modified
    /// Returns true if the update succeeded (i.e. the point exists)
    fn update(&mut self, index: u16, value: &T, options: UpdateOptions) -> bool {
        self.update2(index, value, options) != UpdateInfo::NoPoint
    }

    /// An overload of [`Update::update()`] that provides more information about what occurred
    fn update2(&mut self, index: u16, value: &T, options: UpdateOptions) -> UpdateInfo;
}

/// Point type on which to update the flags
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UpdateFlagsType {
    /// Binary input
    BinaryInput,
    /// Double-bit binary input
    DoubleBitBinaryInput,
    /// Binary output status
    BinaryOutputStatus,
    /// Counter
    Counter,
    /// Frozen counter
    FrozenCounter,
    /// Analog input
    AnalogInput,
    /// Analog output status
    AnalogOutputStatus,
}

/// Trait for updating flags on a point without changing the current value of the point
pub trait UpdateFlags {
    /// Update the flags for the specified point without changing the value
    ///
    /// This is equivalent to getting the current value, changing the flags and the timestamp, then calling update
    fn update_flags(
        &mut self,
        index: u16,
        flags_type: UpdateFlagsType,
        flags: Flags,
        time: Option<Time>,
        options: UpdateOptions,
    ) -> UpdateInfo;
}

/// Trait for getting the current value in the database
pub trait Get<T> {
    /// retrieve the current value off the database.
    fn get(&self, index: u16) -> Option<T>;
}

/// Errors that can occur when manipulating attributes
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AttrDefError(pub(crate) AttrDefErrorDetail);

/// What kind of [`AttrDefError`] occurred
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AttrDefErrorKind {
    /// The attribute is already defined
    AlreadyDefined,
    /// The attribute doesn't have the type expected for set 0
    BadType,
    /// The variation is reserved and can't be defined
    ReservedVariation,
    /// The attribute isn't writable
    NotWritable,
    /// The attribute's value can't be encoded
    BadValue,
}

impl AttrDefError {
    /// What kind of error this is
    pub fn kind(&self) -> AttrDefErrorKind {
        match self.0 {
            AttrDefErrorDetail::AlreadyDefined => AttrDefErrorKind::AlreadyDefined,
            AttrDefErrorDetail::BadType(_) => AttrDefErrorKind::BadType,
            AttrDefErrorDetail::ReservedVariation(_) => AttrDefErrorKind::ReservedVariation,
            AttrDefErrorDetail::NotWritable(_, _) => AttrDefErrorKind::NotWritable,
            AttrDefErrorDetail::BadValue(_) => AttrDefErrorKind::BadValue,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AttrDefErrorDetail {
    /// The attribute is already defined
    #[error("The requested attribute is already defined")]
    AlreadyDefined,
    /// The attribute does not match the type expected for set 0
    #[error("{0}")]
    BadType(TypeError),
    /// The variation is reserved (0, 254 or 255) and cannot be defined, written, or retrieved
    #[error("Reserved variation cannot be defined: {0}")]
    ReservedVariation(u8),
    /// The attribute is not writable
    #[error("Attribute with set = {0:?} and var = {1} cannot be written")]
    NotWritable(AttrSet, u8),
    /// The attribute value cannot be encoded, e.g. a string longer than 255 bytes
    #[error("{0}")]
    BadValue(BadAttribute),
}

impl From<TypeError> for AttrDefErrorDetail {
    fn from(value: TypeError) -> Self {
        Self::BadType(value)
    }
}

impl From<BadAttribute> for AttrDefErrorDetail {
    fn from(value: BadAttribute) -> Self {
        Self::BadValue(value)
    }
}

impl From<AttrDefErrorDetail> for AttrDefError {
    fn from(kind: AttrDefErrorDetail) -> Self {
        Self(kind)
    }
}

/// The points, events and attributes of an outstation
///
/// An [`OutstationBuilder`](crate::outstation::OutstationBuilder) creates it from a
/// [`DatabaseConfig`]; add its points with
/// [`OutstationBuilder::database`](crate::outstation::OutstationBuilder::database), then change it
/// through the outstation's [`DatabaseHandle`] in transactions. It has no public constructor, so a
/// transaction can't replace the outstation's database with another.
pub struct Database {
    pub(crate) inner: details::database::Database,
    max_read_selection: u16,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database").finish_non_exhaustive()
    }
}

impl Database {
    /// An empty database, configured by `config`
    pub(crate) fn new(config: DatabaseConfig) -> Self {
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
    /// use dnp3::master::EventClasses;
    /// use dnp3::outstation::database::DatabaseHandle;
    ///
    /// fn discard_class_2(handle: &mut DatabaseHandle) {
    ///     handle.transaction(|db| db.discard_unselected_events(EventClasses::new(false, true, false)));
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

/// Owns the outstation's database and lends it: fill it through [`DatabaseAccess`], then hand it
/// to the outstation in a [`PreparedDatabase`]. Since the database has no public constructor,
/// nothing can replace it by assignment.
pub(crate) struct DatabaseOwner {
    db: Database,
}

impl std::fmt::Debug for DatabaseOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseOwner").finish_non_exhaustive()
    }
}

impl DatabaseOwner {
    /// An empty database, configured by `config`
    pub(crate) fn new(config: DatabaseConfig) -> Self {
        Self {
            db: Database::new(config),
        }
    }
}

/// A database ready for an outstation: its access, and the limit on the headers a READ selects,
/// read while the database was owned, so building the outstation never waits on the access
pub(crate) struct PreparedDatabase<D> {
    database: D,
    max_read_selection: u16,
}

impl<D> std::fmt::Debug for PreparedDatabase<D> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedDatabase")
            .field("max_read_selection", &self.max_read_selection)
            .finish_non_exhaustive()
    }
}

impl PreparedDatabase<DatabaseOwner> {
    /// The database of `owner`, which the outstation accesses directly
    pub(crate) fn new(owner: DatabaseOwner) -> Self {
        let max_read_selection = owner.db.max_read_selection();
        Self {
            database: owner,
            max_read_selection,
        }
    }

    /// The database, shared: `wrap` turns the owner into the access the outstation uses and
    /// whatever else shares it, such as a handle for other tasks, which it returns. The access
    /// must reach the database of the owner it's given.
    pub(crate) fn share<D, H, F>(self, wrap: F) -> (PreparedDatabase<D>, H)
    where
        D: DatabaseAccess,
        F: FnOnce(DatabaseOwner) -> (D, H),
    {
        let (database, shared) = wrap(self.database);
        let prepared = PreparedDatabase {
            database,
            max_read_selection: self.max_read_selection,
        };
        (prepared, shared)
    }
}

impl<D> PreparedDatabase<D> {
    /// The access to the database, and its limit on the headers a READ selects
    pub(crate) fn into_parts(self) -> (D, u16) {
        (self.database, self.max_read_selection)
    }
}

impl DatabaseAccess for DatabaseOwner {
    fn with_database<R>(&mut self, func: impl FnOnce(&mut Database) -> R) -> R {
        func(&mut self.db)
    }
}

/// Handle type that can be used to perform transactions on an underlying database
#[derive(Clone)]
pub struct DatabaseHandle {
    database: SilentDatabase,
    notify: Arc<Notify>,
}

impl std::fmt::Debug for DatabaseHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseHandle").finish_non_exhaustive()
    }
}

impl DatabaseHandle {
    /// Acquire a mutex on the underlying database and apply a set of changes as a transaction
    ///
    /// `func` runs with the database locked, so it must not wait for space in the outstation's
    /// request queue, as [`OutstationHandle::enable`](crate::outstation::OutstationHandle::enable), [`OutstationHandle::disable`](crate::outstation::OutstationHandle::disable) and
    /// [`OutstationHandle::set_decode_level`](crate::outstation::OutstationHandle::set_decode_level) can: if the queue is full while the outstation waits
    /// for the lock, that wait never ends. [`OutstationHandle::shutdown`](crate::outstation::OutstationHandle::shutdown) never waits.
    pub fn transaction<F, R>(&self, func: F) -> R
    where
        F: FnMut(&mut Database) -> R,
    {
        let ret = self.with_database_silent(func);
        self.notify.notify_one();
        ret
    }

    /// Run `func` with the database locked, without notifying the outstation task of a change
    pub(crate) fn with_database_silent<F, R>(&self, func: F) -> R
    where
        F: FnOnce(&mut Database) -> R,
    {
        self.database.lock(func)
    }

    /// Share the database of `owner`
    pub(crate) fn from_owner(owner: DatabaseOwner) -> Self {
        Self {
            database: SilentDatabase(Arc::new(Mutex::new(owner))),
            notify: Arc::new(Notify::new()),
        }
    }

    /// The handle's parts: the session's access to the database, which doesn't notify, and the
    /// notification of the changes made through a handle, which the session's driver waits on
    pub(crate) fn split(self) -> (SilentDatabase, Arc<Notify>) {
        (self.database, self.notify)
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
/// inside [`DatabaseHandle::transaction`] (through [`Database`]'s implementation), and on a
/// [`DatabaseHandle`].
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

/// Like [`DatabaseHandle::transaction`]: the outstation is told the database changed
impl DatabaseAccess for DatabaseHandle {
    fn with_database<R>(&mut self, func: impl FnOnce(&mut Database) -> R) -> R {
        let ret = self.with_database_silent(func);
        self.notify.notify_one();
        ret
    }
}

/// The shared database, without the notification of its changes: the session's access and that
/// of the callbacks it calls, so the session's own accesses never wake it, and the session looks
/// for changes after every callback anyway
#[derive(Clone)]
pub(crate) struct SilentDatabase(Arc<Mutex<DatabaseOwner>>);

impl SilentDatabase {
    /// Run `func` with the database locked
    ///
    /// This is the only place the lock is taken
    #[expect(
        clippy::expect_used,
        reason = "the mutex is only poisoned by an earlier panic while it was held"
    )]
    fn lock<F, R>(&self, func: F) -> R
    where
        F: FnOnce(&mut Database) -> R,
    {
        self.0
            .lock()
            .expect("database mutex poisoned")
            .with_database(func)
    }
}

impl DatabaseAccess for SilentDatabase {
    fn with_database<R>(&mut self, func: impl FnOnce(&mut Database) -> R) -> R {
        self.lock(func)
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
    fn update2(&mut self, index: u16, value: &BinaryInput, options: UpdateOptions) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<DoubleBitBinaryInput> for Database {
    fn update2(
        &mut self,
        index: u16,
        value: &DoubleBitBinaryInput,
        options: UpdateOptions,
    ) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<BinaryOutputStatus> for Database {
    fn update2(
        &mut self,
        index: u16,
        value: &BinaryOutputStatus,
        options: UpdateOptions,
    ) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<Counter> for Database {
    fn update2(&mut self, index: u16, value: &Counter, options: UpdateOptions) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<FrozenCounter> for Database {
    fn update2(&mut self, index: u16, value: &FrozenCounter, options: UpdateOptions) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<AnalogInput> for Database {
    fn update2(&mut self, index: u16, value: &AnalogInput, options: UpdateOptions) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<AnalogOutputStatus> for Database {
    fn update2(
        &mut self,
        index: u16,
        value: &AnalogOutputStatus,
        options: UpdateOptions,
    ) -> UpdateInfo {
        self.inner.update(value, index, options)
    }
}

impl Update<OctetString> for Database {
    fn update2(&mut self, index: u16, value: &OctetString, options: UpdateOptions) -> UpdateInfo {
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

#[cfg(test)]
mod test {
    use super::*;
    use crate::app::Timestamp;

    const fn binary(val: bool) -> BinaryInput {
        BinaryInput::new(val, Flags::ONLINE, Time::Synchronized(Timestamp::zero()))
    }

    #[test]
    fn returns_no_point_if_point_not_added() {
        let mut db = Database::create(
            DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
            ClassZeroConfig::default(),
            EventBufferConfig::all_types(10),
        );
        assert_eq!(
            UpdateInfo::NoPoint,
            db.update2(0, &binary(true), UpdateOptions::default())
        );
    }

    #[test]
    fn returns_no_event_if_buffer_space_zero() {
        let mut db = Database::create(
            DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
            ClassZeroConfig::default(),
            EventBufferConfig::all_types(0),
        );
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        assert_eq!(
            UpdateInfo::NoEvent,
            db.update2(0, &binary(true), UpdateOptions::default())
        );
    }

    #[test]
    fn returns_created_if_event_detected() {
        let mut db = Database::create(
            DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
            ClassZeroConfig::default(),
            EventBufferConfig::all_types(3),
        );
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        assert_eq!(
            UpdateInfo::Created(0),
            db.update2(0, &binary(true), UpdateOptions::default())
        );
        assert_eq!(
            UpdateInfo::Created(1),
            db.update2(0, &binary(false), UpdateOptions::default())
        );
        assert_eq!(
            UpdateInfo::Created(2),
            db.update2(0, &binary(true), UpdateOptions::default())
        );
    }

    #[test]
    fn returns_overflow_when_event_discarded() {
        let mut db = Database::create(
            DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
            ClassZeroConfig::default(),
            EventBufferConfig::all_types(1),
        );
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        assert_eq!(
            UpdateInfo::Created(0),
            db.update2(0, &binary(true), UpdateOptions::default())
        );
        assert_eq!(
            UpdateInfo::Overflow {
                created: 1,
                discarded: 0
            },
            db.update2(0, &binary(false), UpdateOptions::default())
        );
        assert_eq!(
            UpdateInfo::Overflow {
                created: 2,
                discarded: 1
            },
            db.update2(0, &binary(true), UpdateOptions::default())
        );
    }

    #[test]
    fn returns_overflow_no_event_if_no_change() {
        let mut db = Database::create(
            DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
            ClassZeroConfig::default(),
            EventBufferConfig::all_types(1),
        );
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        assert_eq!(
            UpdateInfo::Created(0),
            db.update2(0, &binary(true), UpdateOptions::default())
        );
        assert_eq!(
            UpdateInfo::NoEvent,
            db.update2(0, &binary(true), UpdateOptions::default())
        );
    }

    const INVALID_DEADBANDS: [f64; 3] = [f64::NAN, -1.0, f64::NEG_INFINITY];
    const VALID_DEADBANDS: [f64; 5] = [0.0, -0.0, 1.5, 1e-310, f64::INFINITY];

    fn empty_db() -> Database {
        Database::create(
            DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
            ClassZeroConfig::default(),
            EventBufferConfig::all_types(1),
        )
    }

    #[test]
    fn analog_deadband_rejects_negative_and_nan() {
        for deadband in INVALID_DEADBANDS {
            assert!(AnalogDeadband::new(deadband).is_err(), "{deadband}");
        }
    }

    #[test]
    fn accepts_analog_points_with_valid_deadband() {
        for value in VALID_DEADBANDS {
            let deadband = AnalogDeadband::new(value).unwrap();
            let mut db = empty_db();
            let input = AnalogInputConfig {
                deadband,
                ..Default::default()
            };
            let output = AnalogOutputStatusConfig {
                deadband,
                ..Default::default()
            };
            assert!(db.add(0, Some(EventClass::Class1), input), "{value}");
            assert!(db.add(0, Some(EventClass::Class1), output), "{value}");
            assert!(Get::<AnalogInput>::get(&db, 0).is_some(), "{value}");
            assert!(Get::<AnalogOutputStatus>::get(&db, 0).is_some(), "{value}");
        }
    }

    fn time() -> Time {
        Time::Synchronized(Timestamp::zero())
    }

    #[test]
    fn infinite_analog_input_deadband_only_reports_flag_and_nan_changes() {
        let mut db = Database::create(
            DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
            ClassZeroConfig::default(),
            EventBufferConfig::all_types(10),
        );
        let config = AnalogInputConfig {
            deadband: AnalogDeadband::new(f64::INFINITY).unwrap(),
            ..Default::default()
        };
        assert!(db.add(0, Some(EventClass::Class1), config));

        let options = UpdateOptions::default();
        let online = Flags::ONLINE;
        let forced = Flags::ONLINE | Flags::LOCAL_FORCED;

        // RESTART -> ONLINE
        assert_eq!(
            UpdateInfo::Created(0),
            db.update2(0, &AnalogInput::new(0.0, online, time()), options)
        );
        for value in [f64::MAX, f64::MIN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                UpdateInfo::NoEvent,
                db.update2(0, &AnalogInput::new(value, online, time()), options),
                "{value}"
            );
        }
        // a change to or from NaN is an event, NaN to NaN isn't
        assert_eq!(
            UpdateInfo::Created(1),
            db.update2(0, &AnalogInput::new(f64::NAN, online, time()), options)
        );
        assert_eq!(
            UpdateInfo::NoEvent,
            db.update2(0, &AnalogInput::new(f64::NAN, online, time()), options)
        );
        assert_eq!(
            UpdateInfo::Created(2),
            db.update2(0, &AnalogInput::new(1.0, online, time()), options)
        );
        assert_eq!(
            UpdateInfo::Created(3),
            db.update2(0, &AnalogInput::new(1.0, forced, time()), options)
        );
    }

    #[test]
    fn infinite_analog_output_status_deadband_only_reports_flag_and_nan_changes() {
        let mut db = Database::create(
            DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
            ClassZeroConfig::default(),
            EventBufferConfig::all_types(10),
        );
        let config = AnalogOutputStatusConfig {
            deadband: AnalogDeadband::new(f64::INFINITY).unwrap(),
            ..Default::default()
        };
        assert!(db.add(0, Some(EventClass::Class1), config));

        let options = UpdateOptions::default();
        let online = Flags::ONLINE;
        let forced = Flags::ONLINE | Flags::LOCAL_FORCED;

        // RESTART -> ONLINE
        assert_eq!(
            UpdateInfo::Created(0),
            db.update2(0, &AnalogOutputStatus::new(0.0, online, time()), options)
        );
        for value in [f64::MAX, f64::MIN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                UpdateInfo::NoEvent,
                db.update2(0, &AnalogOutputStatus::new(value, online, time()), options),
                "{value}"
            );
        }
        // a change to or from NaN is an event, NaN to NaN isn't
        assert_eq!(
            UpdateInfo::Created(1),
            db.update2(
                0,
                &AnalogOutputStatus::new(f64::NAN, online, time()),
                options
            )
        );
        assert_eq!(
            UpdateInfo::NoEvent,
            db.update2(
                0,
                &AnalogOutputStatus::new(f64::NAN, online, time()),
                options
            )
        );
        assert_eq!(
            UpdateInfo::Created(2),
            db.update2(0, &AnalogOutputStatus::new(1.0, online, time()), options)
        );
        assert_eq!(
            UpdateInfo::Created(3),
            db.update2(0, &AnalogOutputStatus::new(1.0, forced, time()), options)
        );
    }

    #[test]
    fn with_database_does_not_notify_unsolicited_waiters() {
        use std::pin::pin;
        use std::task::Poll;

        use crate::util::test_support::poll_once;

        let handle = DatabaseHandle::from_owner(DatabaseOwner::new(DatabaseConfig::new(
            EventBufferConfig::all_types(5),
        )));
        let (_, changes) = handle.clone().split();
        let mut wait = pin!(changes.notified());
        assert!(matches!(poll_once(wait.as_mut()), Poll::Pending));

        // Non-notifying `with_database` must NOT wake the waiter.
        handle.with_database_silent(|_| {});
        assert!(matches!(poll_once(wait.as_mut()), Poll::Pending));

        // Public `DatabaseHandle::transaction` DOES wake the waiter.
        handle.transaction(|_| {});
        assert!(matches!(poll_once(wait.as_mut()), Poll::Ready(())));
    }

    // catches the session's own access, which it also lends to callbacks, waking the session, or
    // the handle's `DatabaseAccess` not waking it, so an update through a helper on the handle
    // would sit unreported
    #[test]
    fn only_the_handles_database_access_notifies_unsolicited_waiters() {
        use std::pin::pin;
        use std::task::Poll;

        use crate::util::test_support::poll_once;

        let mut handle = DatabaseHandle::from_owner(DatabaseOwner::new(DatabaseConfig::new(
            EventBufferConfig::all_types(5),
        )));
        let (mut database, changes) = handle.clone().split();
        let mut wait = pin!(changes.notified());
        assert!(matches!(poll_once(wait.as_mut()), Poll::Pending));

        database.with_database(|_| {});
        assert!(matches!(poll_once(wait.as_mut()), Poll::Pending));

        DatabaseAccess::with_database(&mut handle, |_| {});
        assert!(matches!(poll_once(wait.as_mut()), Poll::Ready(())));
    }
}
