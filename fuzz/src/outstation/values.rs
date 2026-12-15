// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The values of points as the harness compares them: bit for bit, as a flags-only update
//! changes them, as a dead-band measures them, and as an event carries them

use std::fmt::Debug;

use dnp3_core::app::measurement::{
    AnalogInput, AnalogOutputStatus, BinaryInput, BinaryOutputStatus, Counter, DoubleBit,
    DoubleBitBinaryInput, Flags, FrozenCounter, OctetString, Time,
};
use dnp3_core::outstation::database::UpdateFlagsType;

use super::case::PointType;
use super::points::Band;
use crate::wire::{EventValue, Payload};

/// The value of a point of one type
pub(crate) trait Measurement: Clone + Debug {
    /// The type a flags-only update names, unless the type has no flags
    const FLAGS: Option<UpdateFlagsType>;

    /// Whether `other` is the same value, bit for bit
    fn same(&self, other: &Self) -> bool;

    /// This value with new `flags` and `time`, as a flags-only update makes it
    fn with_flags(&self, flags: Flags, time: Option<Time>) -> Self;

    /// The flags and the value a dead-band measures, if the type has a dead-band
    fn level(&self) -> Option<Level>;

    /// What an event of this value carries in a variation that carries its value as `payload`
    fn event_value(&self, payload: Payload) -> EventValue;
}

/// The flags of a binary input or an output status with `value` as its state, in the top bit
fn state(payload: Payload, flags: Flags, value: bool) -> EventValue {
    assert_eq!(
        payload,
        Payload::State,
        "a binary value in another variation"
    );
    EventValue::State(flags.value & 0x7F | u8::from(value) << 7)
}

/// What a dead-band measures of a value: its flags and its value
#[derive(Copy, Clone, Debug)]
pub(crate) struct Level {
    flags: u8,
    amount: Amount,
}

#[derive(Copy, Clone, Debug)]
enum Amount {
    Count(u32),
    Analog(f64),
}

impl Level {
    /// What a dead-band measures of the value a point of `point_type` is added with, as the
    /// docs of adding a point say: 0 with the flags RESTART, if the type has a dead-band
    pub(crate) fn initial(point_type: PointType) -> Option<Self> {
        let amount = match point_type {
            PointType::Counter | PointType::FrozenCounter => Amount::Count(0),
            PointType::Analog | PointType::AnalogOutput => Amount::Analog(0.0),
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
            (Amount::Count(new), Amount::Count(old), Band::Count(band)) => {
                Some(new.abs_diff(old) > band)
            }
            (Amount::Analog(new), Amount::Analog(old), Band::Analog(band)) => {
                (!new.is_nan() && !old.is_nan()).then(|| (new - old).abs() > band)
            }
            _ => panic!("a dead-band of another type than the value"),
        }
    }
}

/// Whether two values are the same, or both missing
pub(crate) fn same<T: Measurement>(a: &Option<T>, b: &Option<T>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.same(b),
        (None, None) => true,
        _ => false,
    }
}

impl Measurement for BinaryInput {
    const FLAGS: Option<UpdateFlagsType> = Some(UpdateFlagsType::BinaryInput);

    fn same(&self, other: &Self) -> bool {
        self == other
    }

    fn with_flags(&self, flags: Flags, time: Option<Time>) -> Self {
        Self {
            flags,
            time,
            ..*self
        }
    }

    fn level(&self) -> Option<Level> {
        None
    }

    fn event_value(&self, payload: Payload) -> EventValue {
        state(payload, self.flags, self.value)
    }
}

impl Measurement for DoubleBitBinaryInput {
    const FLAGS: Option<UpdateFlagsType> = Some(UpdateFlagsType::DoubleBitBinaryInput);

    fn same(&self, other: &Self) -> bool {
        self == other
    }

    fn with_flags(&self, flags: Flags, time: Option<Time>) -> Self {
        Self {
            flags,
            time,
            ..*self
        }
    }

    fn level(&self) -> Option<Level> {
        None
    }

    fn event_value(&self, payload: Payload) -> EventValue {
        assert_eq!(
            payload,
            Payload::State,
            "a double-bit value in another variation"
        );
        let bits = match self.value {
            DoubleBit::Intermediate => 0,
            DoubleBit::DeterminedOff => 1,
            DoubleBit::DeterminedOn => 2,
            DoubleBit::Indeterminate => 3,
        };
        EventValue::State(self.flags.value & 0x3F | bits << 6)
    }
}

impl Measurement for BinaryOutputStatus {
    const FLAGS: Option<UpdateFlagsType> = Some(UpdateFlagsType::BinaryOutputStatus);

    fn same(&self, other: &Self) -> bool {
        self == other
    }

    fn with_flags(&self, flags: Flags, time: Option<Time>) -> Self {
        Self {
            flags,
            time,
            ..*self
        }
    }

    fn level(&self) -> Option<Level> {
        None
    }

    fn event_value(&self, payload: Payload) -> EventValue {
        state(payload, self.flags, self.value)
    }
}

impl Measurement for Counter {
    const FLAGS: Option<UpdateFlagsType> = Some(UpdateFlagsType::Counter);

    fn same(&self, other: &Self) -> bool {
        self == other
    }

    fn with_flags(&self, flags: Flags, time: Option<Time>) -> Self {
        Self {
            flags,
            time,
            ..*self
        }
    }

    fn level(&self) -> Option<Level> {
        Some(Level {
            flags: self.flags.value,
            amount: Amount::Count(self.value),
        })
    }

    fn event_value(&self, payload: Payload) -> EventValue {
        payload.count(self.flags.value, self.value)
    }
}

impl Measurement for FrozenCounter {
    const FLAGS: Option<UpdateFlagsType> = Some(UpdateFlagsType::FrozenCounter);

    fn same(&self, other: &Self) -> bool {
        self == other
    }

    fn with_flags(&self, flags: Flags, time: Option<Time>) -> Self {
        Self {
            flags,
            time,
            ..*self
        }
    }

    fn level(&self) -> Option<Level> {
        Some(Level {
            flags: self.flags.value,
            amount: Amount::Count(self.value),
        })
    }

    fn event_value(&self, payload: Payload) -> EventValue {
        payload.count(self.flags.value, self.value)
    }
}

impl Measurement for AnalogInput {
    const FLAGS: Option<UpdateFlagsType> = Some(UpdateFlagsType::AnalogInput);

    fn same(&self, other: &Self) -> bool {
        self.value.to_bits() == other.value.to_bits()
            && self.flags == other.flags
            && self.time == other.time
    }

    fn with_flags(&self, flags: Flags, time: Option<Time>) -> Self {
        Self {
            flags,
            time,
            ..*self
        }
    }

    fn level(&self) -> Option<Level> {
        Some(Level {
            flags: self.flags.value,
            amount: Amount::Analog(self.value),
        })
    }

    fn event_value(&self, payload: Payload) -> EventValue {
        payload.analog(self.flags.value, self.value)
    }
}

impl Measurement for AnalogOutputStatus {
    const FLAGS: Option<UpdateFlagsType> = Some(UpdateFlagsType::AnalogOutputStatus);

    fn same(&self, other: &Self) -> bool {
        self.value.to_bits() == other.value.to_bits()
            && self.flags == other.flags
            && self.time == other.time
    }

    fn with_flags(&self, flags: Flags, time: Option<Time>) -> Self {
        Self {
            flags,
            time,
            ..*self
        }
    }

    fn level(&self) -> Option<Level> {
        Some(Level {
            flags: self.flags.value,
            amount: Amount::Analog(self.value),
        })
    }

    fn event_value(&self, payload: Payload) -> EventValue {
        payload.analog(self.flags.value, self.value)
    }
}

impl Measurement for OctetString {
    const FLAGS: Option<UpdateFlagsType> = None;

    fn same(&self, other: &Self) -> bool {
        self.value() == other.value()
    }

    /// An octet string has no flags, so no flags-only update
    fn with_flags(&self, _flags: Flags, _time: Option<Time>) -> Self {
        self.clone()
    }

    fn level(&self) -> Option<Level> {
        None
    }

    fn event_value(&self, payload: Payload) -> EventValue {
        assert_eq!(
            payload,
            Payload::Octets,
            "an octet string in another variation"
        );
        EventValue::Octets(self.value().to_vec())
    }
}
