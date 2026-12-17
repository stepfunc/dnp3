// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::var;
use crate::app::parse::parser::{HeaderCollection, HeaderIterator, ObjectHeader, ReadQualifier};
use crate::app::parse::range::Range;
use crate::app::{FunctionCode, Iin2, QualifierCode, Variation};
use crate::outstation::database::details::range::static_db::IndexRange;
use crate::outstation::database::variations::*;
use crate::outstation::database::EventClass;
use crate::outstation::read_log::ReadLog;
use crate::outstation::target::{Selector, Target};

use super::{target, DeviceHeader, DeviceRequest};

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
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "frozen analog reads are not supported yet")
    )]
    FrozenAnalog(Option<StaticFrozenAnalogInputVariation>),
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
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "frozen analog reads are not supported yet")
    )]
    FrozenAnalog(Option<EventFrozenAnalogInputVariation>),
    AnalogOutputStatus(Option<EventAnalogOutputStatusVariation>),
    OctetString,
}

/// What an attribute header of a READ selects
#[derive(Copy, Clone)]
pub(crate) enum AttrHeader {
    /// what an all-objects header reads in every set
    All(InEverySet),
    /// a variation in each of the sets `start` to `stop`, in order: a range may name several
    /// sets (IEEE 1815-2012 A.1.43.2.1), and the variation is 254 for every attribute, 255 for
    /// the list of attribute variations, or one attribute
    Range { var: u8, start: u8, stop: u8 },
}

impl AttrHeader {
    /// A variation over a range of sets, or `None` for a range past set 255: a set is a `u8`, so
    /// those sets can't exist
    fn range(var: u8, range: Range) -> Option<Self> {
        let start = u8::try_from(range.get_start()).ok()?;
        let stop = u8::try_from(range.get_stop()).ok()?;
        Some(Self::Range { var, start, stop })
    }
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
}

/// What a header in a READ request selects: records of the database, or the outstation's own
/// objects, which it reports from its own state
#[derive(Copy, Clone)]
pub(crate) enum ReadSelect {
    Records(ReadHeader),
    Device(DeviceHeader),
}

/// What a READ of a variation selects, whatever its qualifier
#[derive(Copy, Clone)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) enum ReadTarget {
    Class0,
    Static(StaticTarget),
    Event(EventTarget),
    Attr(u8),
    /// the outstation's IIN bits (g80v1)
    Iin,
    /// the outstation's time (g50v1)
    Time,
}

/// What a READ selected outside the database: the error IIN2 bits of its headers, and the
/// outstation's own objects it asks for
#[derive(Copy, Clone, Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct ReadSelection {
    pub(crate) iin2: Iin2,
    pub(crate) device: DeviceRequest,
}

impl ReadSelection {
    /// The selection with the error bits `iin2` added
    pub(crate) fn with_iin2(self, iin2: Iin2) -> Self {
        Self {
            iin2: self.iin2 | iin2,
            ..self
        }
    }
}

/// What each header of a READ request selects in the database, in request order, with the
/// variation and qualifier it was read with
///
/// The headers that READ doesn't support are skipped, and those of the outstation's own objects
/// are gathered. [`ReadHeaders::finish`] gives both, and logs the unsupported headers once for
/// the request.
pub(crate) struct ReadHeaders<'a> {
    headers: HeaderIterator<'a>,
    selector: Selector,
    selection: ReadSelection,
}

impl<'a> ReadHeaders<'a> {
    pub(crate) fn new(headers: &HeaderCollection<'a>) -> Self {
        Self {
            headers: headers.iter(),
            selector: Selector::new(FunctionCode::Read),
            selection: ReadSelection::default(),
        }
    }

    /// The error IIN2 bits of every header in the request that READ doesn't support, or that asks
    /// for objects of the outstation that don't exist, which this logs, and the outstation's own
    /// objects the request asks for
    pub(crate) fn finish<L: ReadLog>(mut self) -> ReadSelection {
        self.by_ref().for_each(drop);
        if let Some((header, count)) = self.selector.unsupported() {
            L::unsupported_headers(header, count);
        }
        self.selection
    }
}

impl Iterator for ReadHeaders<'_> {
    type Item = (ReadHeader, (Variation, QualifierCode));

    fn next(&mut self) -> Option<Self::Item> {
        for header in self.headers.by_ref() {
            let read_with = (header.variation(), header.qualifier());
            match self.selector.select::<ReadTarget>(header) {
                Ok(ReadSelect::Records(read)) => return Some((read, read_with)),
                Ok(ReadSelect::Device(device)) => {
                    self.selection.iin2 |= self.selection.device.add(device);
                }
                Err(err) => self.selection.iin2 |= err,
            }
        }
        None
    }
}

impl Target for ReadTarget {
    type Header<'a> = ReadSelect;

    fn with(self, header: ObjectHeader<'_>) -> Option<ReadSelect> {
        let qualifier = match header {
            ObjectHeader::HeaderOnly(_, qualifier) => qualifier,
            ObjectHeader::AllObjects(_)
            | ObjectHeader::Range(_, _, _)
            | ObjectHeader::Count(_, _, _)
            | ObjectHeader::CountAndPrefix8(_, _)
            | ObjectHeader::CountAndPrefix16(_, _)
            | ObjectHeader::FreeFormat(_)
            | ObjectHeader::IndexList(..) => return None,
        };
        let records = match (self, qualifier) {
            (Self::Class0, ReadQualifier::AllObjects) => Some(ReadHeader::Class0),
            (Self::Static(target), ReadQualifier::AllObjects) => {
                Some(ReadHeader::Static(target, None))
            }
            (Self::Static(target), ReadQualifier::Range(_, range)) => {
                Some(ReadHeader::Static(target, Some(range.into())))
            }
            (Self::Event(target), ReadQualifier::AllObjects) => {
                Some(ReadHeader::Event(target, None))
            }
            (Self::Event(target), ReadQualifier::Count(_, count)) => {
                Some(ReadHeader::Event(target, Some(count.into())))
            }
            (Self::Attr(var), ReadQualifier::AllObjects) => {
                InEverySet::get(var).map(|x| ReadHeader::Attr(AttrHeader::All(x)))
            }
            (Self::Attr(var), ReadQualifier::Range(_, range)) => {
                AttrHeader::range(var, range).map(ReadHeader::Attr)
            }
            // IEEE 1815-2012 Table 12-26: g80v1 is read with a start and stop only
            (Self::Iin, ReadQualifier::Range(_, range)) => {
                return Some(ReadSelect::Device(DeviceHeader::Iin(range)));
            }
            // IEEE 1815-2012 A.23.1.2.3: g50v1 is read with a quantity of 1, accepted at either
            // width of count as a WRITE of it is
            (Self::Time, ReadQualifier::Count(_, 1)) => {
                return Some(ReadSelect::Device(DeviceHeader::Time));
            }
            (Self::Class0, ReadQualifier::Range(_, _) | ReadQualifier::Count(_, _))
            | (Self::Static(_), ReadQualifier::Count(_, _))
            | (Self::Event(_), ReadQualifier::Range(_, _))
            | (Self::Attr(_), ReadQualifier::Count(_, _))
            | (Self::Iin, ReadQualifier::AllObjects | ReadQualifier::Count(_, _))
            | (
                Self::Time,
                ReadQualifier::AllObjects | ReadQualifier::Range(_, _) | ReadQualifier::Count(_, _),
            ) => None,
        };
        records.map(ReadSelect::Records)
    }

    fn get(variation: Variation) -> Option<Self> {
        target::get(variation)
    }
}
