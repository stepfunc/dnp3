// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::outstation::database::variations::*;

// This is always g111vX
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct EventOctetStringVariation;

// This is always g110vX
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct StaticOctetStringVariation;

/// configuration for a `BinaryInput` point
///
/// Start from [`BinaryInputConfig::default`] and change it with the setters.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BinaryInputConfig {
    pub(crate) s_var: StaticBinaryInputVariation,
    pub(crate) e_var: EventBinaryInputVariation,
}

/// configuration for a `DoubleBitBinaryInput` point
///
/// Start from [`DoubleBitBinaryInputConfig::default`] and change it with the setters.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DoubleBitBinaryInputConfig {
    pub(crate) s_var: StaticDoubleBitBinaryInputVariation,
    pub(crate) e_var: EventDoubleBitBinaryInputVariation,
}

/// configuration for a `BinaryOutputStatus` point
///
/// Start from [`BinaryOutputStatusConfig::default`] and change it with the setters.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BinaryOutputStatusConfig {
    pub(crate) s_var: StaticBinaryOutputStatusVariation,
    pub(crate) e_var: EventBinaryOutputStatusVariation,
}

/// configuration for a `Counter` point
///
/// Start from [`CounterConfig::default`] and change it with the setters.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CounterConfig {
    pub(crate) s_var: StaticCounterVariation,
    pub(crate) e_var: EventCounterVariation,
    pub(crate) deadband: u32,
}

/// configuration for a `FrozenCounter` point
///
/// Start from [`FrozenCounterConfig::default`] and change it with the setters.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FrozenCounterConfig {
    pub(crate) s_var: StaticFrozenCounterVariation,
    pub(crate) e_var: EventFrozenCounterVariation,
    pub(crate) deadband: u32,
}

/// configuration for an `AnalogInput` point
///
/// Start from [`AnalogInputConfig::default`] and change it with the setters.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct AnalogInputConfig {
    pub(crate) s_var: StaticAnalogInputVariation,
    pub(crate) e_var: EventAnalogInputVariation,
    pub(crate) deadband: AnalogDeadband,
}

/// configuration for an `AnalogOutputStatus` point
///
/// Start from [`AnalogOutputStatusConfig::default`] and change it with the setters.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct AnalogOutputStatusConfig {
    pub(crate) s_var: StaticAnalogOutputStatusVariation,
    pub(crate) e_var: EventAnalogOutputStatusVariation,
    pub(crate) deadband: AnalogDeadband,
}

impl BinaryInputConfig {
    /// Default static variation (default: [`StaticBinaryInputVariation::Group1Var1`])
    #[must_use]
    pub fn s_var(self, value: StaticBinaryInputVariation) -> Self {
        Self {
            s_var: value,
            ..self
        }
    }

    /// Default event variation (default: [`EventBinaryInputVariation::Group2Var1`])
    #[must_use]
    pub fn e_var(self, value: EventBinaryInputVariation) -> Self {
        Self {
            e_var: value,
            ..self
        }
    }
}

impl Default for BinaryInputConfig {
    fn default() -> Self {
        Self {
            s_var: StaticBinaryInputVariation::Group1Var1,
            e_var: EventBinaryInputVariation::Group2Var1,
        }
    }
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

impl BinaryOutputStatusConfig {
    /// Default static variation (default: [`StaticBinaryOutputStatusVariation::Group10Var2`])
    #[must_use]
    pub fn s_var(self, value: StaticBinaryOutputStatusVariation) -> Self {
        Self {
            s_var: value,
            ..self
        }
    }

    /// Default event variation (default: [`EventBinaryOutputStatusVariation::Group11Var2`])
    #[must_use]
    pub fn e_var(self, value: EventBinaryOutputStatusVariation) -> Self {
        Self {
            e_var: value,
            ..self
        }
    }
}

impl Default for BinaryOutputStatusConfig {
    fn default() -> Self {
        Self {
            s_var: StaticBinaryOutputStatusVariation::Group10Var2,
            e_var: EventBinaryOutputStatusVariation::Group11Var2,
        }
    }
}

impl CounterConfig {
    /// Default static variation (default: [`StaticCounterVariation::Group20Var1`])
    #[must_use]
    pub fn s_var(self, value: StaticCounterVariation) -> Self {
        Self {
            s_var: value,
            ..self
        }
    }

    /// Default event variation (default: [`EventCounterVariation::Group22Var1`])
    #[must_use]
    pub fn e_var(self, value: EventCounterVariation) -> Self {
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

impl Default for CounterConfig {
    fn default() -> Self {
        Self {
            s_var: StaticCounterVariation::Group20Var1,
            e_var: EventCounterVariation::Group22Var1,
            deadband: 0,
        }
    }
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

impl AnalogInputConfig {
    /// Default static variation (default: [`StaticAnalogInputVariation::Group30Var1`])
    #[must_use]
    pub fn s_var(self, value: StaticAnalogInputVariation) -> Self {
        Self {
            s_var: value,
            ..self
        }
    }

    /// Default event variation (default: [`EventAnalogInputVariation::Group32Var1`])
    #[must_use]
    pub fn e_var(self, value: EventAnalogInputVariation) -> Self {
        Self {
            e_var: value,
            ..self
        }
    }

    /// Deadband; zero means that any change produces an event (default: [`AnalogDeadband::default`], zero)
    #[must_use]
    pub fn deadband(self, value: AnalogDeadband) -> Self {
        Self {
            deadband: value,
            ..self
        }
    }
}

impl Default for AnalogInputConfig {
    fn default() -> Self {
        Self {
            s_var: StaticAnalogInputVariation::Group30Var1,
            e_var: EventAnalogInputVariation::Group32Var1,
            deadband: AnalogDeadband::default(),
        }
    }
}

impl AnalogOutputStatusConfig {
    /// Default static variation (default: [`StaticAnalogOutputStatusVariation::Group40Var1`])
    #[must_use]
    pub fn s_var(self, value: StaticAnalogOutputStatusVariation) -> Self {
        Self {
            s_var: value,
            ..self
        }
    }

    /// Default event variation (default: [`EventAnalogOutputStatusVariation::Group42Var1`])
    #[must_use]
    pub fn e_var(self, value: EventAnalogOutputStatusVariation) -> Self {
        Self {
            e_var: value,
            ..self
        }
    }

    /// Deadband; zero means that any change produces an event (default: [`AnalogDeadband::default`], zero)
    #[must_use]
    pub fn deadband(self, value: AnalogDeadband) -> Self {
        Self {
            deadband: value,
            ..self
        }
    }
}

impl Default for AnalogOutputStatusConfig {
    fn default() -> Self {
        Self {
            s_var: StaticAnalogOutputStatusVariation::Group40Var1,
            e_var: EventAnalogOutputStatusVariation::Group42Var1,
            deadband: AnalogDeadband::default(),
        }
    }
}

/// Deadband of an analog point: zero or positive, possibly infinite, never NaN
///
/// A change larger than the deadband produces an event; zero means that any change does.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct AnalogDeadband(f64);

/// Error returned when an [`AnalogDeadband`] is built from a negative or NaN value
#[derive(Copy, Clone, Debug, PartialEq, thiserror::Error)]
#[error("invalid analog deadband {0}: must be zero or positive")]
pub struct InvalidDeadband(f64);

impl AnalogDeadband {
    /// Validate a deadband, rejecting negative values and NaN
    pub fn new(value: f64) -> Result<Self, InvalidDeadband> {
        if value >= 0.0 {
            Ok(Self(value))
        } else {
            Err(InvalidDeadband(value))
        }
    }
}

impl TryFrom<f64> for AnalogDeadband {
    type Error = InvalidDeadband;

    fn try_from(value: f64) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<AnalogDeadband> for f64 {
    fn from(value: AnalogDeadband) -> Self {
        value.0
    }
}

/// Octet strings need no configuration: the size of each value determines its variation
///
/// Use [`OctetStringConfig::default`]; options may be added later.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OctetStringConfig {
    _private: (),
}
