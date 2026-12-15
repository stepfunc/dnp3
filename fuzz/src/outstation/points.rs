// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! How each point is configured, from the case: its index, the class and variations it's
//! reported with by default and its dead-band, and the variation its events are sent with

use dnp3_core::outstation::database::{
    Add, AnalogDeadband, AnalogInputConfig, AnalogOutputStatusConfig, BinaryInputConfig,
    BinaryOutputStatusConfig, CounterConfig, Database, DoubleBitBinaryInputConfig,
    EventAnalogInputVariation as Ai, EventAnalogOutputStatusVariation as Ao,
    EventBinaryInputVariation as Bi, EventBinaryOutputStatusVariation as Bo,
    EventCounterVariation as Ctr, EventDoubleBitBinaryInputVariation as Dbi,
    EventFrozenCounterVariation as Fc, FrozenCounterConfig, OctetStringConfig,
    StaticAnalogInputVariation as SAi, StaticAnalogOutputStatusVariation as SAo,
    StaticBinaryInputVariation as SBi, StaticBinaryOutputStatusVariation as SBo,
    StaticCounterVariation as SCtr, StaticDoubleBitBinaryInputVariation as SDbi,
    StaticFrozenCounterVariation as SFc,
};

use super::case::{PointType, PointsCase, TimeCase, VariationsCase};
use super::channel::{class_of, POINTS, POINT_NUMBERS, POINT_TYPES};

const BINARY_STATIC: [SBi; 2] = [SBi::Group1Var1, SBi::Group1Var2];
const BINARY_EVENTS: [(Bi, u8); 3] = [
    (Bi::Group2Var1, 1),
    (Bi::Group2Var2, 2),
    (Bi::Group2Var3, 3),
];
const DOUBLE_BIT_STATIC: [SDbi; 2] = [SDbi::Group3Var1, SDbi::Group3Var2];
const DOUBLE_BIT_EVENTS: [(Dbi, u8); 3] = [
    (Dbi::Group4Var1, 1),
    (Dbi::Group4Var2, 2),
    (Dbi::Group4Var3, 3),
];
const OUTPUT_STATIC: [SBo; 2] = [SBo::Group10Var1, SBo::Group10Var2];
const OUTPUT_EVENTS: [(Bo, u8); 2] = [(Bo::Group11Var1, 1), (Bo::Group11Var2, 2)];
const COUNTER_STATIC: [SCtr; 4] = [
    SCtr::Group20Var1,
    SCtr::Group20Var2,
    SCtr::Group20Var5,
    SCtr::Group20Var6,
];
const COUNTER_EVENTS: [(Ctr, u8); 4] = [
    (Ctr::Group22Var1, 1),
    (Ctr::Group22Var2, 2),
    (Ctr::Group22Var5, 5),
    (Ctr::Group22Var6, 6),
];
const FROZEN_STATIC: [SFc; 6] = [
    SFc::Group21Var1,
    SFc::Group21Var2,
    SFc::Group21Var5,
    SFc::Group21Var6,
    SFc::Group21Var9,
    SFc::Group21Var10,
];
const FROZEN_EVENTS: [(Fc, u8); 4] = [
    (Fc::Group23Var1, 1),
    (Fc::Group23Var2, 2),
    (Fc::Group23Var5, 5),
    (Fc::Group23Var6, 6),
];
const ANALOG_STATIC: [SAi; 6] = [
    SAi::Group30Var1,
    SAi::Group30Var2,
    SAi::Group30Var3,
    SAi::Group30Var4,
    SAi::Group30Var5,
    SAi::Group30Var6,
];
const ANALOG_EVENTS: [(Ai, u8); 8] = [
    (Ai::Group32Var1, 1),
    (Ai::Group32Var2, 2),
    (Ai::Group32Var3, 3),
    (Ai::Group32Var4, 4),
    (Ai::Group32Var5, 5),
    (Ai::Group32Var6, 6),
    (Ai::Group32Var7, 7),
    (Ai::Group32Var8, 8),
];
const ANALOG_OUTPUT_STATIC: [SAo; 4] = [
    SAo::Group40Var1,
    SAo::Group40Var2,
    SAo::Group40Var3,
    SAo::Group40Var4,
];
const ANALOG_OUTPUT_EVENTS: [(Ao, u8); 8] = [
    (Ao::Group42Var1, 1),
    (Ao::Group42Var2, 2),
    (Ao::Group42Var3, 3),
    (Ao::Group42Var4, 4),
    (Ao::Group42Var5, 5),
    (Ao::Group42Var6, 6),
    (Ao::Group42Var7, 7),
    (Ao::Group42Var8, 8),
];

impl PointType {
    /// The group of this type's events
    pub(crate) fn event_group(self) -> u8 {
        match self {
            Self::Binary => 2,
            Self::DoubleBit => 4,
            Self::BinaryOutput => 11,
            Self::Counter => 22,
            Self::FrozenCounter => 23,
            Self::Analog => 32,
            Self::AnalogOutput => 42,
            Self::OctetString => 111,
        }
    }
}

impl PointsCase {
    /// The points each outstation starts with: their types and indices
    pub(crate) fn initial(&self) -> impl Iterator<Item = (PointType, u16)> + '_ {
        POINT_TYPES
            .into_iter()
            .flat_map(move |x| (0..POINTS).map(move |point| (x, self.index(x, point))))
    }

    /// The index of the point of `point_type` that an operation's `point` picks: one of the
    /// points each outstation starts with, or one of a few more
    pub(crate) fn pick(&self, point_type: PointType, point: u8) -> u16 {
        self.index(point_type, u16::from(point % POINT_NUMBERS))
    }

    /// The index of the point of `point_type` numbered `point`
    pub(crate) fn index(&self, point_type: PointType, point: u16) -> u16 {
        point * self.spacing(point_type)
    }

    /// The class, 1 to 3, of the events of the point of `point_type` at `index`, or 0 if it has
    /// none
    pub(crate) fn class(&self, point_type: PointType, index: u16) -> u8 {
        u8::try_from(self.number(point_type, index) % 4).expect("a class")
    }

    /// Add the point of `point_type` at `index` to `database`, with the class and configuration
    /// of its number, returning whether it's new
    pub(crate) fn add(&self, database: &mut Database, point_type: PointType, index: u16) -> bool {
        let class = class_of(self.class(point_type, index));
        let point = self.number(point_type, index);
        let counter_band = self.counter_band(point_type, index);
        let analog_band = AnalogDeadband::new(self.analog_band(point_type, index))
            .expect("a dead-band, as the harness keeps it");
        match point_type {
            PointType::Binary => {
                let config = BinaryInputConfig::default()
                    .s_var(pick(&BINARY_STATIC, self.binary, point, false))
                    .e_var(pick(&BINARY_EVENTS, self.binary, point, true).0);
                database.add(index, class, config)
            }
            PointType::DoubleBit => {
                let config = DoubleBitBinaryInputConfig::default()
                    .s_var(pick(&DOUBLE_BIT_STATIC, self.double_bit, point, false))
                    .e_var(pick(&DOUBLE_BIT_EVENTS, self.double_bit, point, true).0);
                database.add(index, class, config)
            }
            PointType::BinaryOutput => {
                let config = BinaryOutputStatusConfig::default()
                    .s_var(pick(&OUTPUT_STATIC, self.binary_output, point, false))
                    .e_var(pick(&OUTPUT_EVENTS, self.binary_output, point, true).0);
                database.add(index, class, config)
            }
            PointType::Counter => {
                let config = CounterConfig::default()
                    .s_var(pick(&COUNTER_STATIC, self.counter, point, false))
                    .e_var(pick(&COUNTER_EVENTS, self.counter, point, true).0)
                    .deadband(counter_band);
                database.add(index, class, config)
            }
            PointType::FrozenCounter => {
                let config = FrozenCounterConfig::default()
                    .s_var(pick(&FROZEN_STATIC, self.frozen_counter, point, false))
                    .e_var(pick(&FROZEN_EVENTS, self.frozen_counter, point, true).0)
                    .deadband(counter_band);
                database.add(index, class, config)
            }
            PointType::Analog => {
                let config = AnalogInputConfig::default()
                    .s_var(pick(&ANALOG_STATIC, self.analog, point, false))
                    .e_var(pick(&ANALOG_EVENTS, self.analog, point, true).0)
                    .deadband(analog_band);
                database.add(index, class, config)
            }
            PointType::AnalogOutput => {
                let config = AnalogOutputStatusConfig::default()
                    .s_var(pick(
                        &ANALOG_OUTPUT_STATIC,
                        self.analog_output,
                        point,
                        false,
                    ))
                    .e_var(pick(&ANALOG_OUTPUT_EVENTS, self.analog_output, point, true).0)
                    .deadband(analog_band);
                database.add(index, class, config)
            }
            PointType::OctetString => database.add(index, class, OctetStringConfig::default()),
        }
    }

    /// The dead-band of the point of `point_type` at `index`, which is 0 for every other point
    /// and for the types without one
    pub(crate) fn dead_band(&self, point_type: PointType, index: u16) -> Band {
        match point_type {
            PointType::Counter | PointType::FrozenCounter => {
                Band::Count(self.counter_band(point_type, index))
            }
            _ => Band::Analog(self.analog_band(point_type, index)),
        }
    }

    /// The variation in which an event of the point of `point_type` at `index` is sent by
    /// default, if it has `time`, as its event variation's docs say: without time, a variation
    /// with time is sent as the one without; with unsynchronized time, a binary or double-bit
    /// event with absolute time is sent with relative time. An octet string's is its length
    pub(crate) fn event_variation(&self, point_type: PointType, index: u16, time: TimeCase) -> u8 {
        let point = self.number(point_type, index);
        let configured = match point_type {
            PointType::Binary => pick(&BINARY_EVENTS, self.binary, point, true).1,
            PointType::DoubleBit => pick(&DOUBLE_BIT_EVENTS, self.double_bit, point, true).1,
            PointType::BinaryOutput => pick(&OUTPUT_EVENTS, self.binary_output, point, true).1,
            PointType::Counter => pick(&COUNTER_EVENTS, self.counter, point, true).1,
            PointType::FrozenCounter => pick(&FROZEN_EVENTS, self.frozen_counter, point, true).1,
            PointType::Analog => pick(&ANALOG_EVENTS, self.analog, point, true).1,
            PointType::AnalogOutput => {
                pick(&ANALOG_OUTPUT_EVENTS, self.analog_output, point, true).1
            }
            PointType::OctetString => unreachable!("an octet string's variation is its length"),
        };
        match (point_type, configured, time) {
            (PointType::Binary | PointType::DoubleBit, 2 | 3, TimeCase::None) => 1,
            (PointType::Binary | PointType::DoubleBit, 2, TimeCase::Unsynchronized(_)) => 3,
            (PointType::BinaryOutput, 2, TimeCase::None) => 1,
            (PointType::Counter | PointType::FrozenCounter, 5 | 6, TimeCase::None) => {
                configured - 4
            }
            (PointType::Analog | PointType::AnalogOutput, 3 | 4 | 7 | 8, TimeCase::None) => {
                configured - 2
            }
            _ => configured,
        }
    }

    /// How far apart the indices of the points of `point_type` are: 1 if they're `contiguous`,
    /// so packed headers hold several values
    fn spacing(&self, point_type: PointType) -> u16 {
        if self.contiguous {
            1
        } else {
            point_type as u16
        }
    }

    /// The number of the point of `point_type` at `index`, which picks its class and
    /// configuration
    fn number(&self, point_type: PointType, index: u16) -> u16 {
        index / self.spacing(point_type)
    }

    /// Every other point has a dead-band
    fn banded(&self, point_type: PointType, index: u16) -> bool {
        self.number(point_type, index) % 2 == 1
    }

    fn counter_band(&self, point_type: PointType, index: u16) -> u32 {
        let band = match point_type {
            PointType::Counter => self.counter_dead_band.value(),
            PointType::FrozenCounter => self.frozen_counter_dead_band.value(),
            _ => 0,
        };
        if self.banded(point_type, index) {
            band
        } else {
            0
        }
    }

    /// An analog dead-band, 0 if the case's is negative or NaN, which isn't a dead-band
    fn analog_band(&self, point_type: PointType, index: u16) -> f64 {
        let band = match point_type {
            PointType::Analog => self.analog_dead_band.value(),
            PointType::AnalogOutput => self.analog_output_dead_band.value(),
            _ => 0.0,
        };
        if self.banded(point_type, index) {
            AnalogDeadband::new(band).map_or(0.0, f64::from)
        } else {
            0.0
        }
    }
}

/// The dead-band of a point: a change of its value larger than this, or of its flags, creates an
/// event
#[derive(Copy, Clone, Debug)]
pub(crate) enum Band {
    Count(u32),
    Analog(f64),
}

/// The variation of `list` of the point numbered `point`: the static one, or the `event` one
fn pick<T: Copy>(list: &[T], case: VariationsCase, point: u16, event: bool) -> T {
    let first = if event {
        case.first_event
    } else {
        case.first_static
    };
    let step = usize::from(case.stride) * usize::from(point);
    list[(usize::from(first) + step) % list.len()]
}
