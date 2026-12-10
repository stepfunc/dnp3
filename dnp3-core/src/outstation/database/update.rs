// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::measurement::*;

use super::EventClass;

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

/// Options that control how the update is performed. 99% of the time
/// the default() method should be used to initialize this struct. Very
/// few applications need to use the other options.
#[derive(Debug, Copy, Clone)]
pub struct UpdateOptions {
    /// optionally bypass updating the static_db (current value)
    pub(super) update_static: bool,
    /// determines how/if an event is produced
    pub(super) event_mode: EventMode,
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
    /// An event was created with this id, but its class was full, so the oldest event of the class
    /// was discarded
    Overflow {
        /// Id of the event that was created
        created: u64,
        /// Id of the discarded event, which may be of another type
        discarded: u64,
    },
}

/// Trait for updating an existing value in the database
pub trait Update<T> {
    /// Update the value at `index`, modifying static and event data as `options` say, and return
    /// what happened, which is [`UpdateInfo::NoPoint`] if the point doesn't exist
    fn update(&mut self, index: u16, value: &T, options: UpdateOptions) -> UpdateInfo;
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
