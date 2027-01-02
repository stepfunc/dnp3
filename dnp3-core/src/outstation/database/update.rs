// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::measurement::*;

use super::EventClass;

/// Whether an update produces an event
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum EventMode {
    /// Produce an event when the point detects a change, such as one past its deadband
    Detect,
    /// Produce an event whether the value has changed or not
    Force,
    /// Never produce an event regardless of change
    Suppress,
}

/// Options that control how the update is performed
///
/// Most applications use [`UpdateOptions::default`]. Few need the other options.
#[derive(Debug, Copy, Clone)]
pub struct UpdateOptions {
    /// optionally bypass updating the static_db (current value)
    pub(super) update_static: bool,
    /// determines how/if an event is produced
    pub(super) event_mode: EventMode,
}

impl UpdateOptions {
    /// Options that update the static value if `update_static`, producing events as `event_mode`
    /// says
    pub const fn new(update_static: bool, event_mode: EventMode) -> Self {
        Self {
            update_static,
            event_mode,
        }
    }

    /// Update the static value without producing an event, as when setting a point's first value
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

/// Adding a point to the database
///
/// A point whose class is `None` produces no events. Every point starts with its type's default
/// value and, if it has flags, RESTART.
///
/// Add the points of a type in increasing order of index if you can. Adding one below others
/// moves all of those, so adding tens of thousands in random order can take seconds. Gaps between
/// indices cost nothing.
pub trait Add<T> {
    /// Add a point at `index` with `config`
    ///
    /// Returns false, leaving the database unchanged, if a point of this type already exists
    /// at the index
    fn add(&mut self, index: u16, class: Option<EventClass>, config: T) -> bool;
}

/// Removing a point from the database
///
/// [`Database`](super::Database) implements it for each point type it stores: [`BinaryInput`],
/// [`DoubleBitBinaryInput`], [`BinaryOutputStatus`], [`Counter`], [`FrozenCounter`],
/// [`AnalogInput`], [`AnalogOutputStatus`] and [`OctetString`].
pub trait Remove<T> {
    /// Remove the point at `index`, returning whether it existed
    ///
    /// Events already buffered are still reported.
    ///
    /// Every point of the type above the index moves, so remove many points from the highest index
    /// down: removing tens of thousands in increasing order can take seconds.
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

/// Updating the value of a point
///
/// [`Database`](super::Database) implements it for each point type it stores: [`BinaryInput`],
/// [`DoubleBitBinaryInput`], [`BinaryOutputStatus`], [`Counter`], [`FrozenCounter`],
/// [`AnalogInput`], [`AnalogOutputStatus`] and [`OctetString`].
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
    #[cfg(feature = "double-bit-inputs")]
    DoubleBitBinaryInput,
    /// Binary output status
    BinaryOutputStatus,
    /// Counter
    Counter,
    /// Frozen counter
    #[cfg(feature = "frozen-counters")]
    FrozenCounter,
    /// Analog input
    AnalogInput,
    /// Analog output status
    AnalogOutputStatus,
}

/// Updating the flags of a point without changing its value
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

/// Reading the current value of a point
///
/// [`Database`](super::Database) implements it for each point type it stores: [`BinaryInput`],
/// [`DoubleBitBinaryInput`], [`BinaryOutputStatus`], [`Counter`], [`FrozenCounter`],
/// [`AnalogInput`], [`AnalogOutputStatus`] and [`OctetString`].
pub trait Get<T> {
    /// The current value of the point at `index`, if it exists
    fn get(&self, index: u16) -> Option<T>;
}
