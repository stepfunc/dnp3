// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! An event in the buffer: its id, its point, its measurement and the variation to write it in

use crate::app::measurement;
use crate::outstation::PointType;
use crate::outstation::database::config::*;
use crate::outstation::database::read::EventTarget;
use crate::outstation::database::variations::*;
use crate::util::BadWrite;

use super::writer::EventWriter;

/// An event in the buffer
pub(super) struct Record {
    /// ids are in the order the events were inserted
    pub(super) id: u64,
    pub(super) index: u16,
    pub(super) event: Event,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Variation<T>
where
    T: Copy,
{
    default: T,
    selected: T,
}

impl<T> Variation<T>
where
    T: Copy,
{
    pub(crate) fn new(default: T) -> Self {
        Self {
            default,
            selected: default,
        }
    }

    fn select_default(&mut self) {
        self.selected = self.default
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Event {
    Binary(
        measurement::BinaryInput,
        Variation<EventBinaryInputVariation>,
    ),
    #[cfg(feature = "double-bit-inputs")]
    DoubleBitBinary(
        measurement::DoubleBitBinaryInput,
        Variation<EventDoubleBitBinaryInputVariation>,
    ),
    BinaryOutputStatus(
        measurement::BinaryOutputStatus,
        Variation<EventBinaryOutputStatusVariation>,
    ),
    Counter(measurement::Counter, Variation<EventCounterVariation>),
    #[cfg(feature = "frozen-counters")]
    FrozenCounter(
        measurement::FrozenCounter,
        Variation<EventFrozenCounterVariation>,
    ),
    Analog(
        measurement::AnalogInput,
        Variation<EventAnalogInputVariation>,
    ),
    AnalogOutputStatus(
        measurement::AnalogOutputStatus,
        Variation<EventAnalogOutputStatusVariation>,
    ),
    OctetString(
        measurement::OctetString,
        Variation<EventOctetStringVariation>,
    ),
}

impl Event {
    pub(super) fn point_type(&self) -> PointType {
        match self {
            Event::Binary(_, _) => PointType::BinaryInput,
            #[cfg(feature = "double-bit-inputs")]
            Event::DoubleBitBinary(_, _) => PointType::DoubleBitBinaryInput,
            Event::BinaryOutputStatus(_, _) => PointType::BinaryOutputStatus,
            Event::Counter(_, _) => PointType::Counter,
            #[cfg(feature = "frozen-counters")]
            Event::FrozenCounter(_, _) => PointType::FrozenCounter,
            Event::Analog(_, _) => PointType::AnalogInput,
            Event::AnalogOutputStatus(_, _) => PointType::AnalogOutputStatus,
            Event::OctetString(_, _) => PointType::OctetString,
        }
    }

    /// the length of an octet string
    pub(super) fn octets(&self) -> Option<usize> {
        match self {
            Event::OctetString(bytes, _) => Some(bytes.len().into()),
            _ => None,
        }
    }

    pub(super) fn select_default_variation(&mut self) {
        match self {
            Event::Binary(_, v) => v.select_default(),
            #[cfg(feature = "double-bit-inputs")]
            Event::DoubleBitBinary(_, v) => v.select_default(),
            Event::BinaryOutputStatus(_, v) => v.select_default(),
            Event::Counter(_, v) => v.select_default(),
            #[cfg(feature = "frozen-counters")]
            Event::FrozenCounter(_, v) => v.select_default(),
            Event::Analog(_, v) => v.select_default(),
            Event::AnalogOutputStatus(_, v) => v.select_default(),
            Event::OctetString(_, v) => v.select_default(),
        }
    }

    /// select the variation that a READ of this type of event asks for, if any
    pub(super) fn select_variation(&mut self, target: EventTarget) {
        match (self, target) {
            (Event::Binary(_, v), EventTarget::Binary(Some(x))) => v.selected = x,
            #[cfg(feature = "double-bit-inputs")]
            (Event::DoubleBitBinary(_, v), EventTarget::DoubleBitBinary(Some(x))) => v.selected = x,
            (Event::BinaryOutputStatus(_, v), EventTarget::BinaryOutputStatus(Some(x))) => {
                v.selected = x;
            }
            (Event::Counter(_, v), EventTarget::Counter(Some(x))) => v.selected = x,
            #[cfg(feature = "frozen-counters")]
            (Event::FrozenCounter(_, v), EventTarget::FrozenCounter(Some(x))) => v.selected = x,
            (Event::Analog(_, v), EventTarget::Analog(Some(x))) => v.selected = x,
            (Event::AnalogOutputStatus(_, v), EventTarget::AnalogOutputStatus(Some(x))) => {
                v.selected = x;
            }
            _ => {}
        }
    }

    #[inline]
    pub(super) fn write(&self, index: u16, writer: &mut EventWriter) -> Result<(), BadWrite> {
        match &self {
            Event::Binary(evt, v) => writer.write(evt, index, v.selected),
            #[cfg(feature = "double-bit-inputs")]
            Event::DoubleBitBinary(evt, v) => writer.write(evt, index, v.selected),
            Event::BinaryOutputStatus(evt, v) => writer.write(evt, index, v.selected),
            Event::Counter(evt, v) => writer.write(evt, index, v.selected),
            #[cfg(feature = "frozen-counters")]
            Event::FrozenCounter(evt, v) => writer.write(evt, index, v.selected),
            Event::Analog(evt, v) => writer.write(evt, index, v.selected),
            Event::AnalogOutputStatus(evt, v) => writer.write(evt, index, v.selected),
            Event::OctetString(evt, v) => writer.write(evt, index, v.selected),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Event {
        pub(in super::super) fn has_default_variation(&self) -> bool {
            match self {
                Event::Binary(_, v) => v.selected == v.default,
                Event::DoubleBitBinary(_, v) => v.selected == v.default,
                Event::BinaryOutputStatus(_, v) => v.selected == v.default,
                Event::Counter(_, v) => v.selected == v.default,
                Event::FrozenCounter(_, v) => v.selected == v.default,
                Event::Analog(_, v) => v.selected == v.default,
                Event::AnalogOutputStatus(_, v) => v.selected == v.default,
                Event::OctetString(_, v) => v.selected == v.default,
            }
        }
    }
}
