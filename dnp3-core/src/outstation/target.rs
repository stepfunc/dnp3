// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::{AttrSet, Attribute};
use crate::app::gen::count::CountVariation;
use crate::app::gen::prefixed::PrefixedVariation;
use crate::app::gen::ranged::RangedVariation;
use crate::app::parse::bit::BitSequence;
use crate::app::parse::count::CountSequence;
use crate::app::parse::index_list::IndexList;
use crate::app::parse::parser::{ObjectHeader, ReadQualifier};
use crate::app::parse::prefix::Prefix;
use crate::app::parse::range::RangedSequence;
use crate::app::parse::traits::FixedSizeVariation;
use crate::app::variations::{Group34Var1, Group34Var2, Group34Var3, Group50Var1, Group50Var3};
use crate::app::{FunctionCode, Iin2, QualifierCode, Variation};
use crate::outstation::database::details::attrs::map::AttrError;
use crate::outstation::database::EventClass;
use crate::outstation::{PointIndices, PointType};
use crate::util::skipped::{Count, Skipped};

/// What a function does with the objects of a variation, whatever their qualifier
///
/// The targets of a function are the one list of the headers it supports: [`Selector::select`]
/// takes the header it handles from the target, and gives the error for a header it doesn't from
/// whether the variation has a target.
pub(crate) trait Target: Copy {
    /// What a header with a qualifier that the function supports selects
    type Header<'a>;

    /// The target of a variation, or `None` if the function doesn't support it with any qualifier
    fn get(variation: Variation) -> Option<Self>;

    /// What a header of this target selects, or `None` if the function doesn't support the
    /// header (its qualifier, or what it selects)
    fn with(self, header: ObjectHeader<'_>) -> Option<Self::Header<'_>>;
}

/// Selects the headers of one request, and logs the ones that its function doesn't support and
/// the objects it refuses once each for the request
pub(crate) struct Selector {
    function: FunctionCode,
    unsupported: Skipped<Unsupported>,
    refused: Skipped<Refusal>,
}

impl Selector {
    pub(crate) const fn new(function: FunctionCode) -> Self {
        Self {
            function,
            unsupported: Skipped::new(),
            refused: Skipped::new(),
        }
    }

    /// What a header in the request selects, or the error for one that the function doesn't
    /// support: a header of a variation that the function supports, but not with this header (its
    /// qualifier, or what it selects), is a parameter error, and any other is an unsupported object
    pub(crate) fn select<'a, T: Target>(
        &mut self,
        header: ObjectHeader<'a>,
    ) -> Result<T::Header<'a>, Iin2> {
        let unsupported = Unsupported::of(&header);
        let target = T::get(header.variation());
        target.and_then(|x| x.with(header)).ok_or_else(|| {
            self.unsupported.add(unsupported);
            if target.is_some() {
                Iin2::PARAMETER_ERROR
            } else {
                Iin2::OBJECT_UNKNOWN
            }
        })
    }

    /// The first header that the function doesn't support and how many, if there were any
    pub(crate) fn unsupported(&self) -> Option<(Unsupported, Count)> {
        self.unsupported.first()
    }

    /// Refuse objects of a header that the function supports, giving the IIN2 bit that reports it
    pub(crate) fn refuse(&mut self, refusal: Refusal) -> Iin2 {
        self.refused.add(refusal);
        refusal.iin2()
    }

    /// Log the headers that the function doesn't support and the objects it refused, one line
    /// for each, if there were any
    pub(crate) fn log(&self) {
        if let Some((header, count)) = self.unsupported() {
            log_unsupported(self.function, header, count);
        }
        if let Some((refusal, count)) = self.refused.first() {
            warn!("{:?} refused {refusal}{count}", self.function);
        }
    }
}

/// A header that a function doesn't support, as the log describes it
#[derive(Copy, Clone)]
pub(crate) enum Unsupported {
    /// a variation with a qualifier
    Header(Variation, QualifierCode),
    /// an attribute variation with a range that isn't one attribute set, the most an attribute
    /// header can name with a range
    AttrRange {
        variation: Variation,
        start: u16,
        stop: u16,
    },
}

impl Unsupported {
    /// How the log describes `header`, if the function doesn't support it
    fn of(header: &ObjectHeader<'_>) -> Self {
        match header {
            ObjectHeader::HeaderOnly(
                variation @ Variation::Group0(_),
                ReadQualifier::Range(_, range),
            ) if AttrSet::from_range(*range).is_err() => Self::AttrRange {
                variation: *variation,
                start: range.get_start(),
                stop: range.get_stop(),
            },
            _ => Self::Header(header.variation(), header.qualifier()),
        }
    }
}

impl core::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Header(variation, qualifier) => {
                write!(f, "{variation} with qualifier {qualifier}")
            }
            Self::AttrRange {
                variation,
                start,
                stop,
            } => write!(
                f,
                "{variation} with the range {start} to {stop}, which isn't one attribute set"
            ),
        }
    }
}

/// Why a function refuses objects of a header it supports
#[derive(Copy, Clone)]
pub(crate) enum Refusal {
    /// an attribute that can't be written
    Attribute(AttrError),
    /// an attribute that the application didn't write
    AttributeRejected { set: AttrSet, variation: u8 },
    /// a WRITE of an IIN bit other than the restart bit, or of the restart bit to one
    IinBit { index: u16, value: bool },
    /// a time header without exactly one object
    NotOneTime(Variation),
    /// a WRITE of the last recorded time (g50v3) without a RECORD_CURRENT_TIME before it
    NoRecordedTime,
    /// a WRITE of the last recorded time after the clock went back past the time it was recorded
    ClockRollback,
    /// a WRITE of a last recorded time that overflows once the time since then is added
    TimeOverflow,
    /// a FREEZE_AT_TIME header without a valid time and interval (g50v2) before it
    NoFreezeTime(Variation),
}

impl Refusal {
    /// The IIN2 bit that reports the refusal
    fn iin2(self) -> Iin2 {
        match self {
            Self::Attribute(err) => err.into(),
            Self::AttributeRejected { .. }
            | Self::IinBit { .. }
            | Self::NotOneTime(_)
            | Self::NoRecordedTime
            | Self::ClockRollback
            | Self::TimeOverflow
            | Self::NoFreezeTime(_) => Iin2::PARAMETER_ERROR,
        }
    }
}

impl core::fmt::Display for Refusal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Attribute(err) => write!(f, "an attribute: {err}"),
            Self::AttributeRejected { set, variation } => write!(
                f,
                "attribute variation {variation} of set {}, which the application didn't write",
                set.value()
            ),
            Self::IinBit { index, value } => write!(f, "a write of IIN index {index} to {value}"),
            Self::NotOneTime(variation) => write!(f, "{variation} without exactly one object"),
            Self::NoRecordedTime => f.write_str("g50v3 without a preceding RECORD_CURRENT_TIME"),
            Self::ClockRollback => {
                f.write_str("g50v3 after the clock went back since RECORD_CURRENT_TIME")
            }
            Self::TimeOverflow => f.write_str("g50v3 whose time overflows with the delay added"),
            Self::NoFreezeTime(variation) => write!(f, "{variation} without a preceding g50v2"),
        }
    }
}

/// Log the first header that a function doesn't support, and how many
pub(crate) fn log_unsupported(function: FunctionCode, header: Unsupported, count: Count) {
    warn!("{function:?} doesn't support {header}{count}");
}

/// What a WRITE of a variation writes
#[derive(Copy, Clone)]
pub(crate) enum WriteTarget {
    Attr,
    Iin,
    AbsoluteTime,
    LastRecordedTime,
    DeadBand,
}

/// The objects of a header that WRITE supports
pub(crate) enum WriteHeader<'a> {
    Attr(Attribute<'a>),
    Iin(BitSequence<'a>),
    AbsoluteTime(CountSequence<'a, Group50Var1>),
    LastRecordedTime(CountSequence<'a, Group50Var3>),
    DeadBands16(DeadBands<'a, Group34Var1>),
    DeadBands32(DeadBands<'a, Group34Var2>),
    DeadBandsFloat(DeadBands<'a, Group34Var3>),
}

/// The analog input dead-bands of one variation in a range or a count and prefix header
pub(crate) enum DeadBands<'a, V: FixedSizeVariation> {
    Range(RangedSequence<'a, V>),
    OneBytePrefix(CountSequence<'a, Prefix<u8, V>>),
    TwoBytePrefix(CountSequence<'a, Prefix<u16, V>>),
}

impl Target for WriteTarget {
    type Header<'a> = WriteHeader<'a>;

    fn get(variation: Variation) -> Option<Self> {
        let target = match variation {
            Variation::Group0(var) if var != 255 => Self::Attr,
            Variation::Group34Var1 | Variation::Group34Var2 | Variation::Group34Var3 => {
                Self::DeadBand
            }
            Variation::Group50Var1 => Self::AbsoluteTime,
            Variation::Group50Var3 => Self::LastRecordedTime,
            Variation::Group80Var1 => Self::Iin,
            _ => return None,
        };
        Some(target)
    }

    fn with(self, header: ObjectHeader<'_>) -> Option<WriteHeader<'_>> {
        let header = match self {
            Self::Attr => match header {
                ObjectHeader::Range(_, _, RangedVariation::Group0(attr)) => WriteHeader::Attr(attr),
                _ => return None,
            },
            Self::Iin => match header {
                ObjectHeader::Range(_, _, RangedVariation::Group80Var1(bits)) => {
                    WriteHeader::Iin(bits)
                }
                _ => return None,
            },
            Self::AbsoluteTime => match header {
                ObjectHeader::Count(_, _, CountVariation::Group50Var1(seq)) => {
                    WriteHeader::AbsoluteTime(seq)
                }
                _ => return None,
            },
            Self::LastRecordedTime => match header {
                ObjectHeader::Count(_, _, CountVariation::Group50Var3(seq)) => {
                    WriteHeader::LastRecordedTime(seq)
                }
                _ => return None,
            },
            Self::DeadBand => dead_bands(header)?,
        };
        Some(header)
    }
}

/// The dead bands a WRITE header of g34v1, g34v2 or g34v3 carries, if its qualifier is supported
fn dead_bands(header: ObjectHeader<'_>) -> Option<WriteHeader<'_>> {
    let header = match header {
        ObjectHeader::Range(_, _, RangedVariation::Group34Var1(seq)) => {
            WriteHeader::DeadBands16(DeadBands::Range(seq))
        }
        ObjectHeader::Range(_, _, RangedVariation::Group34Var2(seq)) => {
            WriteHeader::DeadBands32(DeadBands::Range(seq))
        }
        ObjectHeader::Range(_, _, RangedVariation::Group34Var3(seq)) => {
            WriteHeader::DeadBandsFloat(DeadBands::Range(seq))
        }
        ObjectHeader::CountAndPrefix8(_, PrefixedVariation::Group34Var1(seq)) => {
            WriteHeader::DeadBands16(DeadBands::OneBytePrefix(seq))
        }
        ObjectHeader::CountAndPrefix8(_, PrefixedVariation::Group34Var2(seq)) => {
            WriteHeader::DeadBands32(DeadBands::OneBytePrefix(seq))
        }
        ObjectHeader::CountAndPrefix8(_, PrefixedVariation::Group34Var3(seq)) => {
            WriteHeader::DeadBandsFloat(DeadBands::OneBytePrefix(seq))
        }
        ObjectHeader::CountAndPrefix16(_, PrefixedVariation::Group34Var1(seq)) => {
            WriteHeader::DeadBands16(DeadBands::TwoBytePrefix(seq))
        }
        ObjectHeader::CountAndPrefix16(_, PrefixedVariation::Group34Var2(seq)) => {
            WriteHeader::DeadBands32(DeadBands::TwoBytePrefix(seq))
        }
        ObjectHeader::CountAndPrefix16(_, PrefixedVariation::Group34Var3(seq)) => {
            WriteHeader::DeadBandsFloat(DeadBands::TwoBytePrefix(seq))
        }
        _ => return None,
    };
    Some(header)
}

/// The counters that IMMEDIATE_FREEZE, FREEZE_AND_CLEAR and FREEZE_AT_TIME freeze, named by g20v0
#[derive(Copy, Clone)]
pub(crate) struct FreezeTarget;

impl Target for FreezeTarget {
    type Header<'a> = PointIndices;

    fn get(variation: Variation) -> Option<Self> {
        match variation {
            Variation::Group20Var0 => Some(Self),
            _ => None,
        }
    }

    fn with(self, header: ObjectHeader<'_>) -> Option<PointIndices> {
        match header {
            ObjectHeader::AllObjects(_) => Some(PointIndices::All),
            ObjectHeader::Range(_, range, RangedVariation::Group20Var0) => {
                Some(PointIndices::Range(range.get_start(), range.get_stop()))
            }
            _ => None,
        }
    }
}

/// What an ASSIGN_CLASS header of a variation names: the class of the assignment set it starts
/// (`None` for no events, g60v1), a type of point, or output commands (IEEE 1815-2012 Table 4-12)
#[derive(Copy, Clone)]
pub(crate) enum AssignClassTarget {
    Class(Option<EventClass>),
    Points(PointType),
    /// binary (g12v0) or analog (g41v0) output commands, which have no events in this library
    Commands,
}

/// A header of an ASSIGN_CLASS request
pub(crate) enum AssignClassHeader<'a> {
    /// a class object header, which starts an assignment set
    Class(Option<EventClass>),
    /// the points of a type that the assignment set applies to: all of them, or a range
    Points(PointType, PointIndices),
    /// the points of a type that the assignment set applies to, by an index list
    List(PointType, IndexList<'a>),
    /// output commands, all of a type or a range, which the assignment set changes nothing for:
    /// the outstation reports no output command events, and keeps no list of commands to check
    /// the indices against
    Commands,
}

impl Target for AssignClassTarget {
    type Header<'a> = AssignClassHeader<'a>;

    fn get(variation: Variation) -> Option<Self> {
        let target = match variation {
            Variation::Group60Var1 => Self::Class(None),
            Variation::Group60Var2 => Self::Class(Some(EventClass::Class1)),
            Variation::Group60Var3 => Self::Class(Some(EventClass::Class2)),
            Variation::Group60Var4 => Self::Class(Some(EventClass::Class3)),
            Variation::Group1Var0 => Self::Points(PointType::BinaryInput),
            Variation::Group3Var0 => Self::Points(PointType::DoubleBitBinaryInput),
            Variation::Group10Var0 => Self::Points(PointType::BinaryOutputStatus),
            Variation::Group20Var0 => Self::Points(PointType::Counter),
            Variation::Group21Var0 => Self::Points(PointType::FrozenCounter),
            Variation::Group30Var0 => Self::Points(PointType::AnalogInput),
            Variation::Group40Var0 => Self::Points(PointType::AnalogOutputStatus),
            Variation::Group110(0) => Self::Points(PointType::OctetString),
            Variation::Group12Var0 | Variation::Group41Var0 => Self::Commands,
            _ => return None,
        };
        Some(target)
    }

    fn with(self, header: ObjectHeader<'_>) -> Option<AssignClassHeader<'_>> {
        match (self, header) {
            (Self::Class(class), ObjectHeader::AllObjects(_)) => {
                Some(AssignClassHeader::Class(class))
            }
            (Self::Points(point_type), ObjectHeader::AllObjects(_)) => {
                Some(AssignClassHeader::Points(point_type, PointIndices::All))
            }
            // octet strings are named by a g110v0 range, which carries no values
            (
                Self::Points(point_type),
                ObjectHeader::Range(_, range, _)
                | ObjectHeader::HeaderOnly(_, ReadQualifier::Range(_, range)),
            ) => {
                let indices = PointIndices::Range(range.get_start(), range.get_stop());
                Some(AssignClassHeader::Points(point_type, indices))
            }
            (Self::Points(point_type), ObjectHeader::IndexList(_, list)) => {
                Some(AssignClassHeader::List(point_type, list))
            }
            (
                Self::Commands,
                ObjectHeader::HeaderOnly(_, ReadQualifier::AllObjects | ReadQualifier::Range(..)),
            ) => Some(AssignClassHeader::Commands),
            _ => None,
        }
    }
}

/// The class of events that an ENABLE or DISABLE UNSOLICITED header names
impl Target for EventClass {
    type Header<'a> = Self;

    fn get(variation: Variation) -> Option<Self> {
        match variation {
            Variation::Group60Var2 => Some(Self::Class1),
            Variation::Group60Var3 => Some(Self::Class2),
            Variation::Group60Var4 => Some(Self::Class3),
            _ => None,
        }
    }

    fn with(self, header: ObjectHeader<'_>) -> Option<Self> {
        match header {
            ObjectHeader::AllObjects(_) => Some(self),
            _ => None,
        }
    }
}
