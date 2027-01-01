// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::{AttrSet, var};
use crate::app::parse::parser::{
    HeaderCollection, HeaderIterator, HeaderOnlyQualifier, ObjectHeader,
};
use crate::app::parse::range::Range;
use crate::app::{FunctionCode, Iin, Iin2, QualifierCode, Timestamp, Variation};
use crate::outstation::PointType;
use crate::outstation::database::EventClass;
use crate::outstation::database::details::range::static_db::IndexRange;
use crate::outstation::database::variations::*;
use crate::outstation::read_log::ReadLog;
use crate::outstation::target::{Selector, Target};

use super::target;

/// The attribute sets a range names: a parsed range whose stop is a set number, 0 to 255
#[derive(Copy, Clone)]
pub(crate) struct SetRange {
    first: u8,
    last: u8,
}

impl SetRange {
    /// The sets `range` names, if its stop is a set number
    pub(crate) fn new(range: Range) -> Option<Self> {
        Some(Self {
            first: range.get_start().try_into().ok()?,
            last: range.get_stop().try_into().ok()?,
        })
    }

    /// The sets it names, in order
    pub(crate) fn sets(self) -> impl Iterator<Item = AttrSet> {
        (self.first..=self.last).map(AttrSet::new)
    }
}

/// The static points of one type that a READ selects, in the variation it asks for, if any
#[derive(Copy, Clone)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) enum StaticTarget {
    Binary(Option<StaticBinaryInputVariation>),
    DoubleBitBinary(Option<StaticDoubleBitBinaryInputVariation>),
    BinaryOutputStatus(Option<StaticBinaryOutputStatusVariation>),
    Counter(Option<StaticCounterVariation>),
    FrozenCounter(Option<StaticFrozenCounterVariation>),
    Analog(Option<StaticAnalogInputVariation>),
    AnalogOutputStatus(Option<StaticAnalogOutputStatusVariation>),
    OctetString,
    AnalogInputDeadBand(Option<AnalogInputDeadBandVariation>),
}

/// The events that a READ selects: those of a class, or those of one type in the variation it
/// asks for, if any
#[derive(Copy, Clone)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) enum EventTarget {
    Class(EventClass),
    Binary(Option<EventBinaryInputVariation>),
    DoubleBitBinary(Option<EventDoubleBitBinaryInputVariation>),
    BinaryOutputStatus(Option<EventBinaryOutputStatusVariation>),
    Counter(Option<EventCounterVariation>),
    FrozenCounter(Option<EventFrozenCounterVariation>),
    Analog(Option<EventAnalogInputVariation>),
    AnalogOutputStatus(Option<EventAnalogOutputStatusVariation>),
    OctetString,
}

impl EventTarget {
    /// the type of the events, unless they're those of a class
    pub(crate) fn point_type(self) -> Option<PointType> {
        match self {
            Self::Class(_) => None,
            Self::Binary(_) => Some(PointType::BinaryInput),
            Self::DoubleBitBinary(_) => Some(PointType::DoubleBitBinaryInput),
            Self::BinaryOutputStatus(_) => Some(PointType::BinaryOutputStatus),
            Self::Counter(_) => Some(PointType::Counter),
            Self::FrozenCounter(_) => Some(PointType::FrozenCounter),
            Self::Analog(_) => Some(PointType::AnalogInput),
            Self::AnalogOutputStatus(_) => Some(PointType::AnalogOutputStatus),
            Self::OctetString => Some(PointType::OctetString),
        }
    }

    /// whether it asks for a variation, rather than for the default one of each event
    pub(crate) fn has_variation(self) -> bool {
        matches!(
            self,
            Self::Binary(Some(_))
                | Self::DoubleBitBinary(Some(_))
                | Self::BinaryOutputStatus(Some(_))
                | Self::Counter(Some(_))
                | Self::FrozenCounter(Some(_))
                | Self::Analog(Some(_))
                | Self::AnalogOutputStatus(Some(_))
        )
    }
}

/// What an attribute header of a READ selects
#[derive(Copy, Clone)]
pub(crate) enum AttrHeader {
    /// what an all-objects header reads in every set
    All(InEverySet),
    /// a variation of the sets that a range names
    Sets { variation: u8, sets: SetRange },
}

/// What an all-objects attribute header reads in every set: a READ can ask only for these that
/// way
#[derive(Copy, Clone)]
pub(crate) enum InEverySet {
    /// every attribute (g0v254)
    AllAttributes,
    /// the list of attribute variations (g0v255)
    VariationList,
}

impl InEverySet {
    fn get(variation: u8) -> Option<Self> {
        match variation {
            var::ALL_ATTRIBUTES_REQUEST => Some(Self::AllAttributes),
            var::LIST_OF_ATTRIBUTE_VARIATIONS => Some(Self::VariationList),
            _ => None,
        }
    }
}

/// What a header in a READ request selects
///
/// This type does not borrow any data so doesn't have lifetime constraints like the object
/// header types in the parser
#[derive(Copy, Clone)]
pub(crate) enum ReadHeader {
    /// the static points that class 0 includes
    Class0,
    /// the static points of one type: all of them, or those in a range
    Static(StaticTarget, Option<IndexRange>),
    /// the events of a class or of one type: all of them, or at most a count
    Event(EventTarget, Option<usize>),
    Attr(AttrHeader),
    /// the outstation's internal indications in a range of their bits, 0 to 15 (g80v1)
    Iin(IndexRange),
    /// the outstation's time (g50v1)
    Time,
}

/// What a READ of the outstation's internal indications (g80v1) and time (g50v1) reports, taken
/// once when the READ is selected
#[derive(Copy, Clone, Default)]
pub(crate) struct DeviceValues {
    /// the session's bits, if the READ names the internal indications
    pub(crate) iin: Iin,
    /// `None` without a clock, or when the READ doesn't ask for the time
    pub(crate) time: Option<Timestamp>,
}

/// What a READ of a variation selects, whatever its qualifier
#[derive(Copy, Clone)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) enum ReadTarget {
    Class0,
    Static(StaticTarget),
    Event(EventTarget),
    Attr(u8),
    Iin,
    Time,
}

impl ReadHeader {
    /// What a header in a READ request selects, or the error for one that READ doesn't support
    fn parse(header: ObjectHeader, selector: &mut Selector) -> Result<ReadHeader, Iin2> {
        selector.select::<ReadTarget>(header)
    }
}

/// What each header of a READ request that READ supports selects, in request order, with the
/// variation and qualifier it was read with
///
/// The headers that READ doesn't support are skipped. [`ReadHeaders::finish`] gives their error
/// and logs them once for the request.
pub(crate) struct ReadHeaders<'a> {
    headers: HeaderIterator<'a>,
    selector: Selector,
    unsupported: Iin2,
}

impl<'a> ReadHeaders<'a> {
    pub(crate) fn new(headers: &HeaderCollection<'a>) -> Self {
        Self {
            headers: headers.iter(),
            selector: Selector::new(FunctionCode::Read),
            unsupported: Iin2::default(),
        }
    }

    /// The error IIN2 bits of every header in the request that READ doesn't support, which this
    /// logs
    pub(crate) fn finish<L: ReadLog>(mut self) -> Iin2 {
        self.by_ref().for_each(drop);
        if let Some((header, count)) = self.selector.unsupported() {
            L::unsupported_headers(header, count);
        }
        self.unsupported
    }
}

impl Iterator for ReadHeaders<'_> {
    type Item = (ReadHeader, (Variation, QualifierCode));

    fn next(&mut self) -> Option<Self::Item> {
        for header in self.headers.by_ref() {
            let read_with = (header.variation(), header.qualifier());
            match ReadHeader::parse(header, &mut self.selector) {
                Ok(read) => return Some((read, read_with)),
                Err(err) => self.unsupported |= err,
            }
        }
        None
    }
}

/// The index of the last bit of the internal indications, IIN2.7
const LAST_IIN_BIT: u16 = 15;

impl Target for ReadTarget {
    type Header<'a> = ReadHeader;

    fn with(self, header: ObjectHeader<'_>) -> Option<ReadHeader> {
        let qualifier = match header {
            ObjectHeader::HeaderOnly(_, qualifier) => qualifier,
            ObjectHeader::Range(_, _, _)
            | ObjectHeader::Count(_, _, _)
            | ObjectHeader::CountAndPrefix8(_, _)
            | ObjectHeader::CountAndPrefix16(_, _)
            | ObjectHeader::FreeFormat(_)
            | ObjectHeader::IndexList(..) => return None,
        };
        match (self, qualifier) {
            (Self::Class0, HeaderOnlyQualifier::AllObjects) => Some(ReadHeader::Class0),
            (Self::Static(target), HeaderOnlyQualifier::AllObjects) => {
                Some(ReadHeader::Static(target, None))
            }
            (Self::Static(target), HeaderOnlyQualifier::Range(_, range)) => {
                Some(ReadHeader::Static(target, Some(range.into())))
            }
            (Self::Event(target), HeaderOnlyQualifier::AllObjects) => {
                Some(ReadHeader::Event(target, None))
            }
            (Self::Event(target), HeaderOnlyQualifier::Count(_, count)) => {
                Some(ReadHeader::Event(target, Some(count.into())))
            }
            (Self::Attr(var), HeaderOnlyQualifier::AllObjects) => {
                InEverySet::get(var).map(|x| ReadHeader::Attr(AttrHeader::All(x)))
            }
            // a set is numbered 0 to 255
            (Self::Attr(variation), HeaderOnlyQualifier::Range(_, range)) => {
                Some(ReadHeader::Attr(AttrHeader::Sets {
                    variation,
                    sets: SetRange::new(range)?,
                }))
            }
            // the internal indications are 16 bits
            (Self::Iin, HeaderOnlyQualifier::Range(_, range)) => {
                (range.get_stop() <= LAST_IIN_BIT).then(|| ReadHeader::Iin(range.into()))
            }
            // the time is one object
            (Self::Time, HeaderOnlyQualifier::Count(_, count)) => {
                (count == 1).then_some(ReadHeader::Time)
            }
            (Self::Class0, HeaderOnlyQualifier::Range(_, _) | HeaderOnlyQualifier::Count(_, _))
            | (Self::Static(_), HeaderOnlyQualifier::Count(_, _))
            | (Self::Event(_), HeaderOnlyQualifier::Range(_, _))
            | (Self::Attr(_), HeaderOnlyQualifier::Count(_, _))
            | (Self::Iin, HeaderOnlyQualifier::AllObjects | HeaderOnlyQualifier::Count(_, _))
            | (Self::Time, HeaderOnlyQualifier::AllObjects | HeaderOnlyQualifier::Range(_, _)) => {
                None
            }
        }
    }

    fn get(variation: Variation) -> Option<Self> {
        target::get(variation)
    }
}
