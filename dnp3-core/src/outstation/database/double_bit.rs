// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Double-bit binary inputs (groups 3 and 4): their configuration, and how the database keeps and
//! writes them

use super::db::Database;
use super::details::event::record::{Event, Variation as EventVariation};
use super::details::event::write_fn::ToVariationCto;
use super::details::family::{Family, UpdatableFlags};
use super::details::range::static_db::{FlagsDetector, PointConfig, PointMap, StaticDatabase};
use super::details::range::traits::StaticVariation;
use super::details::range::writer::{BitConverter, RangeWriter};
use super::read::StaticTarget;
use super::variations::*;
use super::{Add, ClassZeroConfig, EventClass};
use crate::app::measurement::{DoubleBit, DoubleBitBinaryInput, Flags, Time};
use crate::app::response::convert::WireFlags;
use crate::app::variations::{Group3Var2, Group4Var3, Variation};
use crate::util::BadWrite;

/// configuration for a `DoubleBitBinaryInput` point
///
/// Start from [`DoubleBitBinaryInputConfig::default`] and change it with the setters.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DoubleBitBinaryInputConfig {
    pub(crate) s_var: StaticDoubleBitBinaryInputVariation,
    pub(crate) e_var: EventDoubleBitBinaryInputVariation,
}

impl DoubleBitBinaryInputConfig {
    /// Default static variation (default: [`StaticDoubleBitBinaryInputVariation::Group3Var1`])
    #[must_use]
    pub fn s_var(self, value: StaticDoubleBitBinaryInputVariation) -> Self {
        Self {
            s_var: value,
            ..self
        }
    }

    /// Default event variation (default: [`EventDoubleBitBinaryInputVariation::Group4Var1`])
    #[must_use]
    pub fn e_var(self, value: EventDoubleBitBinaryInputVariation) -> Self {
        Self {
            e_var: value,
            ..self
        }
    }
}

impl Default for DoubleBitBinaryInputConfig {
    fn default() -> Self {
        Self {
            s_var: StaticDoubleBitBinaryInputVariation::Group3Var1,
            e_var: EventDoubleBitBinaryInputVariation::Group4Var1,
        }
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

impl Family for DoubleBitBinaryInput {
    type EventVariation = EventDoubleBitBinaryInputVariation;
    type StaticVariation = StaticDoubleBitBinaryInputVariation;
    type Detector = FlagsDetector;

    fn create_event(&self, default_variation: Self::EventVariation) -> Event {
        Event::DoubleBitBinary(*self, EventVariation::new(default_variation))
    }

    fn points(db: &StaticDatabase) -> &PointMap<Self> {
        &db.double_bit_binary
    }

    fn points_mut(db: &mut StaticDatabase) -> &mut PointMap<Self> {
        &mut db.double_bit_binary
    }

    fn class_zero_target(config: &ClassZeroConfig) -> Option<StaticTarget> {
        config
            .double_bit_binary
            .then_some(StaticTarget::DoubleBitBinary(None))
    }
}

impl UpdatableFlags for DoubleBitBinaryInput {
    fn update_flags(&mut self, flags: Flags, time: Option<Time>) {
        self.flags = flags;
        self.time = time;
    }
}

impl Default for DoubleBitBinaryInput {
    fn default() -> Self {
        Self::new(
            DoubleBit::Indeterminate,
            Flags::RESTART,
            Time::unsynchronized(0),
        )
    }
}

impl StaticVariation<DoubleBitBinaryInput> for StaticDoubleBitBinaryInputVariation {
    fn promote(&self, value: &DoubleBitBinaryInput) -> Self {
        if let StaticDoubleBitBinaryInputVariation::Group3Var1 = self {
            if value.flags.without(Flags::STATE | Flags::DOUBLE_BIT_LOW) == Flags::ONLINE {
                *self
            } else {
                StaticDoubleBitBinaryInputVariation::Group3Var2
            }
        } else {
            *self
        }
    }

    fn write(
        self,
        writer: &mut RangeWriter,
        index: u16,
        value: &DoubleBitBinaryInput,
    ) -> Result<(), BadWrite> {
        match self {
            Self::Group3Var1 => writer.write_packed(index, Variation::Group3Var1, value.value),
            Self::Group3Var2 => writer.write_fixed::<Group3Var2, _>(index, value),
        }
    }
}

impl BitConverter for DoubleBit {
    const NUM_BITS: u8 = 2;

    fn to_mask(&self) -> u8 {
        match self {
            Self::Intermediate => 0b00,
            Self::DeterminedOff => 0b01,
            Self::DeterminedOn => 0b10,
            Self::Indeterminate => 0b11,
        }
    }
}

impl ToVariationCto<Group4Var3> for DoubleBitBinaryInput {
    fn get_time(&self) -> Option<Time> {
        self.time
    }

    fn to_cto_variation(&self, timestamp: u16) -> Group4Var3 {
        Group4Var3 {
            flags: self.get_wire_flags(),
            time: timestamp,
        }
    }
}
