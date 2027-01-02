// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::variations::Variation;

/// A type of static point that has events
///
/// [`OutstationApplication::assign_class`] names the type of the points an ASSIGN_CLASS request
/// assigns to a class, and [`BufferState::events_of`] counts the buffered events of a type.
///
/// [`OutstationApplication::assign_class`]: crate::outstation::OutstationApplication::assign_class
/// [`BufferState::events_of`]: crate::outstation::BufferState::events_of
#[non_exhaustive]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum PointType {
    /// Binary inputs (g1), whose events are g2
    BinaryInput,
    /// Double-bit binary inputs (g3), whose events are g4
    #[cfg(feature = "double-bit-inputs")]
    DoubleBitBinaryInput,
    /// Binary output status (g10), whose events are g11
    BinaryOutputStatus,
    /// Counters (g20), whose events are g22
    Counter,
    /// Frozen counters (g21), whose events are g23
    #[cfg(feature = "frozen-counters")]
    FrozenCounter,
    /// Analog inputs (g30), whose events are g32
    AnalogInput,
    /// Analog output status (g40), whose events are g42
    AnalogOutputStatus,
    /// Octet strings (g110), whose events are g111
    OctetString,
}

impl PointType {
    pub(crate) const ALL: &[Self] = &[
        Self::BinaryInput,
        #[cfg(feature = "double-bit-inputs")]
        Self::DoubleBitBinaryInput,
        Self::BinaryOutputStatus,
        Self::Counter,
        #[cfg(feature = "frozen-counters")]
        Self::FrozenCounter,
        Self::AnalogInput,
        Self::AnalogOutputStatus,
        Self::OctetString,
    ];

    /// The type of the points that an ASSIGN_CLASS header of `variation` names (IEEE 1815-2012
    /// Table 4-12), or `None` if it names none
    pub(crate) fn assigned_by(variation: Variation) -> Option<Self> {
        let point_type = match variation {
            Variation::Group1Var0 => Self::BinaryInput,
            #[cfg(feature = "double-bit-inputs")]
            Variation::Group3Var0 => Self::DoubleBitBinaryInput,
            Variation::Group10Var0 => Self::BinaryOutputStatus,
            Variation::Group20Var0 => Self::Counter,
            #[cfg(feature = "frozen-counters")]
            Variation::Group21Var0 => Self::FrozenCounter,
            Variation::Group30Var0 => Self::AnalogInput,
            Variation::Group40Var0 => Self::AnalogOutputStatus,
            Variation::Group110(0) => Self::OctetString,
            _ => return None,
        };
        Some(point_type)
    }
}
