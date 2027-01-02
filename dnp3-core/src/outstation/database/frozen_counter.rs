// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Frozen counters (groups 21 and 23): their configuration, and how the database keeps and writes
//! them

use super::db::Database;
use super::details::event::record::{Event, Variation};
use super::details::family::{Family, UpdatableFlags};
use super::details::range::static_db::{Deadband, HasValue, PointConfig, PointMap, StaticDatabase};
use super::details::range::traits::StaticVariation;
use super::details::range::writer::RangeWriter;
use super::read::StaticTarget;
use super::variations::*;
use super::{Add, ClassZeroConfig, EventClass};
use crate::app::measurement::{Flags, FrozenCounter, Time};
use crate::app::variations::{
    Group21Var1, Group21Var2, Group21Var5, Group21Var6, Group21Var9, Group21Var10,
};
use crate::util::BadWrite;

/// configuration for a `FrozenCounter` point
///
/// Start from [`FrozenCounterConfig::default`] and change it with the setters.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FrozenCounterConfig {
    pub(crate) s_var: StaticFrozenCounterVariation,
    pub(crate) e_var: EventFrozenCounterVariation,
    pub(crate) deadband: u32,
}

impl FrozenCounterConfig {
    /// Default static variation (default: [`StaticFrozenCounterVariation::Group21Var1`])
    #[must_use]
    pub fn s_var(self, value: StaticFrozenCounterVariation) -> Self {
        Self {
            s_var: value,
            ..self
        }
    }

    /// Default event variation (default: [`EventFrozenCounterVariation::Group23Var1`])
    #[must_use]
    pub fn e_var(self, value: EventFrozenCounterVariation) -> Self {
        Self {
            e_var: value,
            ..self
        }
    }

    /// Deadband; zero means that any change produces an event (default: 0)
    #[must_use]
    pub fn deadband(self, value: u32) -> Self {
        Self {
            deadband: value,
            ..self
        }
    }
}

impl Default for FrozenCounterConfig {
    fn default() -> Self {
        Self {
            s_var: StaticFrozenCounterVariation::Group21Var1,
            e_var: EventFrozenCounterVariation::Group23Var1,
            deadband: 0,
        }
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

impl Family for FrozenCounter {
    type EventVariation = EventFrozenCounterVariation;
    type StaticVariation = StaticFrozenCounterVariation;
    type Detector = Deadband<u32>;

    fn create_event(&self, default_variation: Self::EventVariation) -> Event {
        Event::FrozenCounter(*self, Variation::new(default_variation))
    }

    fn points(db: &StaticDatabase) -> &PointMap<Self> {
        &db.frozen_counter
    }

    fn points_mut(db: &mut StaticDatabase) -> &mut PointMap<Self> {
        &mut db.frozen_counter
    }

    fn class_zero_target(config: &ClassZeroConfig) -> Option<StaticTarget> {
        config
            .frozen_counter
            .then_some(StaticTarget::FrozenCounter(None))
    }
}

impl UpdatableFlags for FrozenCounter {
    fn update_flags(&mut self, flags: Flags, time: Option<Time>) {
        self.flags = flags;
        self.time = time;
    }
}

impl HasValue<u32> for FrozenCounter {
    fn value(&self) -> u32 {
        self.value
    }
}

impl StaticVariation<FrozenCounter> for StaticFrozenCounterVariation {
    fn promote(&self, value: &FrozenCounter) -> Self {
        if value.flags == Flags::ONLINE {
            return *self;
        }

        match self {
            Self::Group21Var9 => Self::Group21Var1,
            Self::Group21Var10 => Self::Group21Var2,
            Self::Group21Var1 | Self::Group21Var2 | Self::Group21Var5 | Self::Group21Var6 => *self,
        }
    }

    fn write(
        self,
        writer: &mut RangeWriter,
        index: u16,
        value: &FrozenCounter,
    ) -> Result<(), BadWrite> {
        match self {
            Self::Group21Var1 => writer.write_fixed::<Group21Var1, _>(index, value),
            Self::Group21Var2 => writer.write_fixed::<Group21Var2, _>(index, value),
            Self::Group21Var5 => writer.write_fixed::<Group21Var5, _>(index, value),
            Self::Group21Var6 => writer.write_fixed::<Group21Var6, _>(index, value),
            Self::Group21Var9 => writer.write_fixed::<Group21Var9, _>(index, value),
            Self::Group21Var10 => writer.write_fixed::<Group21Var10, _>(index, value),
        }
    }
}
