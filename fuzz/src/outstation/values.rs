// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The values of points as the harness compares them: bit for bit, as a flags-only update
//! changes them, as a dead-band measures them, and as an event carries them

use dnp3_core::app::measurement::{
    AnalogInput, AnalogOutputStatus, BinaryInput, BinaryOutputStatus, Counter, DoubleBit,
    DoubleBitBinaryInput, Flags, FrozenCounter, OctetString, Time,
};
use dnp3_core::outstation::database::{
    Database, Get, Remove, Update, UpdateFlagsType, UpdateInfo, UpdateOptions,
};

use super::case::{PointType, Value};
use super::points::Band;
use crate::wire::{EventValue, Payload};

/// The value of a point of any type
#[derive(Clone, Debug)]
pub(crate) enum Reading {
    Binary(BinaryInput),
    DoubleBit(DoubleBitBinaryInput),
    BinaryOutput(BinaryOutputStatus),
    Counter(Counter),
    FrozenCounter(FrozenCounter),
    Analog(AnalogInput),
    AnalogOutput(AnalogOutputStatus),
    /// boxed, as it's eight times the size of the others
    OctetString(Box<OctetString>),
}

/// What a value is, besides its flags and time
#[derive(Debug, PartialEq)]
enum Amount<'a> {
    /// of a binary input or an output status
    State(bool),
    /// the two bits of a double-bit input
    DoubleBit(u8),
    Count(u32),
    /// an analog value, by its bits
    Analog(u64),
    Octets(&'a [u8]),
}

/// What a dead-band measures of a value: its flags and its value
#[derive(Copy, Clone, Debug)]
pub(crate) struct Level {
    flags: u8,
    amount: Change,
}

#[derive(Copy, Clone, Debug)]
enum Change {
    Count(u32),
    Analog(f64),
}

impl Level {
    /// What a dead-band measures of the value a point of `point_type` is added with, as the
    /// docs of adding a point say: 0 with the flags RESTART, if the type has a dead-band
    pub(crate) fn initial(point_type: PointType) -> Option<Self> {
        let amount = match point_type {
            PointType::Counter | PointType::FrozenCounter => Change::Count(0),
            PointType::Analog | PointType::AnalogOutput => Change::Analog(0.0),
            _ => return None,
        };
        Some(Self {
            flags: Flags::RESTART.value,
            amount,
        })
    }

    /// Whether `self` differs from `last` by more than `band`, as the docs of the dead-bands say:
    /// other flags, or a value further away than the dead-band. `None` if a NaN makes it a
    /// matter of the core's choice
    pub(crate) fn exceeds(&self, last: &Self, band: Band) -> Option<bool> {
        if self.flags != last.flags {
            return Some(true);
        }
        match (self.amount, last.amount, band) {
            (Change::Count(new), Change::Count(old), Band::Count(band)) => {
                Some(new.abs_diff(old) > band)
            }
            (Change::Analog(new), Change::Analog(old), Band::Analog(band)) => {
                (!new.is_nan() && !old.is_nan()).then(|| (new - old).abs() > band)
            }
            _ => panic!("a dead-band of another type than the value"),
        }
    }
}

impl PointType {
    /// The type a flags-only update names, unless the type has no flags
    pub(crate) fn flags_type(self) -> Option<UpdateFlagsType> {
        let flags_type = match self {
            Self::Binary => UpdateFlagsType::BinaryInput,
            Self::DoubleBit => UpdateFlagsType::DoubleBitBinaryInput,
            Self::BinaryOutput => UpdateFlagsType::BinaryOutputStatus,
            Self::Counter => UpdateFlagsType::Counter,
            Self::FrozenCounter => UpdateFlagsType::FrozenCounter,
            Self::Analog => UpdateFlagsType::AnalogInput,
            Self::AnalogOutput => UpdateFlagsType::AnalogOutputStatus,
            Self::OctetString => return None,
        };
        Some(flags_type)
    }

    /// Remove the point of this type at `index` from `database`, returning whether it had it
    pub(crate) fn remove(self, database: &mut Database, index: u16) -> bool {
        match self {
            Self::Binary => Remove::<BinaryInput>::remove(database, index),
            Self::DoubleBit => Remove::<DoubleBitBinaryInput>::remove(database, index),
            Self::BinaryOutput => Remove::<BinaryOutputStatus>::remove(database, index),
            Self::Counter => Remove::<Counter>::remove(database, index),
            Self::FrozenCounter => Remove::<FrozenCounter>::remove(database, index),
            Self::Analog => Remove::<AnalogInput>::remove(database, index),
            Self::AnalogOutput => Remove::<AnalogOutputStatus>::remove(database, index),
            Self::OctetString => Remove::<OctetString>::remove(database, index),
        }
    }
}

impl Reading {
    /// The value `value` gives a point, with `flags` and `time`, unless it only changes the
    /// flags. An octet string is cut to 255 bytes
    pub(crate) fn of(value: &Value, flags: Flags, time: Option<Time>) -> Option<Self> {
        let reading = match *value {
            Value::Binary(value) => Self::Binary(BinaryInput { value, flags, time }),
            Value::DoubleBit(state) => {
                let value = match state & 0x03 {
                    0 => DoubleBit::Intermediate,
                    1 => DoubleBit::DeterminedOff,
                    2 => DoubleBit::DeterminedOn,
                    _ => DoubleBit::Indeterminate,
                };
                Self::DoubleBit(DoubleBitBinaryInput { value, flags, time })
            }
            Value::BinaryOutput(value) => {
                Self::BinaryOutput(BinaryOutputStatus { value, flags, time })
            }
            Value::Counter(x) => {
                let value = x.value();
                Self::Counter(Counter { value, flags, time })
            }
            Value::FrozenCounter(x) => {
                let value = x.value();
                Self::FrozenCounter(FrozenCounter { value, flags, time })
            }
            Value::Analog(x) => {
                let value = x.value();
                Self::Analog(AnalogInput { value, flags, time })
            }
            Value::AnalogOutput(x) => {
                let value = x.value();
                Self::AnalogOutput(AnalogOutputStatus { value, flags, time })
            }
            Value::OctetString(ref bytes) => {
                let bytes = &bytes[..bytes.len().min(usize::from(u8::MAX))];
                Self::OctetString(Box::new(
                    OctetString::new(bytes).expect("255 bytes at most"),
                ))
            }
            Value::Flags(_) => return None,
        };
        Some(reading)
    }

    /// The current value of the point of `point_type` at `index` of `database`, if it has it
    pub(crate) fn get(database: &Database, point_type: PointType, index: u16) -> Option<Self> {
        match point_type {
            PointType::Binary => database.get(index).map(Self::Binary),
            PointType::DoubleBit => database.get(index).map(Self::DoubleBit),
            PointType::BinaryOutput => database.get(index).map(Self::BinaryOutput),
            PointType::Counter => database.get(index).map(Self::Counter),
            PointType::FrozenCounter => database.get(index).map(Self::FrozenCounter),
            PointType::Analog => database.get(index).map(Self::Analog),
            PointType::AnalogOutput => database.get(index).map(Self::AnalogOutput),
            PointType::OctetString => database.get(index).map(|x| Self::OctetString(Box::new(x))),
        }
    }

    /// Update the point at `index` of `database` to this value
    pub(crate) fn update(
        &self,
        database: &mut Database,
        index: u16,
        options: UpdateOptions,
    ) -> UpdateInfo {
        match self {
            Self::Binary(x) => database.update(index, x, options),
            Self::DoubleBit(x) => database.update(index, x, options),
            Self::BinaryOutput(x) => database.update(index, x, options),
            Self::Counter(x) => database.update(index, x, options),
            Self::FrozenCounter(x) => database.update(index, x, options),
            Self::Analog(x) => database.update(index, x, options),
            Self::AnalogOutput(x) => database.update(index, x, options),
            Self::OctetString(x) => database.update(index, &**x, options),
        }
    }

    /// This value with new `flags` and `time`, as a flags-only update makes it. An octet string
    /// has no flags
    pub(crate) fn with_flags(&self, flags: Flags, time: Option<Time>) -> Self {
        match *self {
            Self::Binary(x) => Self::Binary(BinaryInput { flags, time, ..x }),
            Self::DoubleBit(x) => Self::DoubleBit(DoubleBitBinaryInput { flags, time, ..x }),
            Self::BinaryOutput(x) => Self::BinaryOutput(BinaryOutputStatus { flags, time, ..x }),
            Self::Counter(x) => Self::Counter(Counter { flags, time, ..x }),
            Self::FrozenCounter(x) => Self::FrozenCounter(FrozenCounter { flags, time, ..x }),
            Self::Analog(x) => Self::Analog(AnalogInput { flags, time, ..x }),
            Self::AnalogOutput(x) => Self::AnalogOutput(AnalogOutputStatus { flags, time, ..x }),
            Self::OctetString(_) => self.clone(),
        }
    }

    /// Whether `other` is the same value, bit for bit
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }

    /// The flags and the value a dead-band measures, if the type has a dead-band
    pub(crate) fn level(&self) -> Option<Level> {
        let (amount, flags, _) = self.parts();
        let amount = match (self, amount) {
            (_, Amount::Count(count)) => Change::Count(count),
            (Self::Analog(x), _) => Change::Analog(x.value),
            (Self::AnalogOutput(x), _) => Change::Analog(x.value),
            _ => return None,
        };
        Some(Level { flags, amount })
    }

    /// What an event of this value carries in a variation that carries its value as `payload`:
    /// the flags of a binary input or an output status with its state in the top bit, those of
    /// a double-bit input with its state in the top two, or the value as `payload` converts it
    pub(crate) fn event_value(&self, payload: Payload) -> EventValue {
        let (amount, flags, _) = self.parts();
        let state = |state: u8| {
            assert_eq!(payload, Payload::State, "a state in another variation");
            EventValue::State(state)
        };
        match amount {
            Amount::State(on) => state(flags & 0x7F | u8::from(on) << 7),
            Amount::DoubleBit(bits) => state(flags & 0x3F | bits << 6),
            Amount::Count(count) => payload.count(flags, count),
            Amount::Analog(bits) => payload.analog(flags, f64::from_bits(bits)),
            Amount::Octets(bytes) => {
                assert_eq!(payload, Payload::Octets, "octets in another variation");
                EventValue::Octets(bytes.to_vec())
            }
        }
    }

    /// What the value is, its flags and its time. An octet string has neither
    fn parts(&self) -> (Amount<'_>, u8, Option<Time>) {
        match self {
            Self::Binary(x) => (Amount::State(x.value), x.flags.value, x.time),
            Self::DoubleBit(x) => {
                let bits = match x.value {
                    DoubleBit::Intermediate => 0,
                    DoubleBit::DeterminedOff => 1,
                    DoubleBit::DeterminedOn => 2,
                    DoubleBit::Indeterminate => 3,
                };
                (Amount::DoubleBit(bits), x.flags.value, x.time)
            }
            Self::BinaryOutput(x) => (Amount::State(x.value), x.flags.value, x.time),
            Self::Counter(x) => (Amount::Count(x.value), x.flags.value, x.time),
            Self::FrozenCounter(x) => (Amount::Count(x.value), x.flags.value, x.time),
            Self::Analog(x) => (Amount::Analog(x.value.to_bits()), x.flags.value, x.time),
            Self::AnalogOutput(x) => (Amount::Analog(x.value.to_bits()), x.flags.value, x.time),
            Self::OctetString(x) => (Amount::Octets(x.value()), 0, None),
        }
    }
}
