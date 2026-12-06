// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::{BitAnd, Deref};

use crate::app::attr::{AttrSet, OwnedAttribute};
use crate::app::control::CommandStatus;
use crate::app::format::write::HeaderWriter;
use crate::app::gen::prefixed::PrefixedVariation;
use crate::app::parse::count::CountSequence;
use crate::app::parse::parser::{HeaderCollection, ObjectHeader};
use crate::app::parse::prefix::Prefix;
use crate::app::parse::traits::Index;
use crate::app::variations::*;
use crate::app::CommandObject;
use crate::app::Timestamp;
use crate::app::Variation::Group0;
use crate::master::error::{BadEncoding, CommandResponseError, TaskErrorDetail};
use crate::outstation::FreezeInterval;

/// Controls how a command request is issued
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CommandMode {
    /// Master will use the `DIRECT_OPERATE` function code in a single request/response
    DirectOperate,
    /// Master will use the `SELECT` function code followed by `OPERATE` in two pass request/response
    SelectBeforeOperate,
}

/// Controls which time synchronization procedure is used
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TimeSyncProcedure {
    /// Master will use the LAN procedure: RECORD_CURRENT_TIME followed by WRITE g50v3
    Lan,
    /// Master will use the non-LAN procedure: DELAY_MEASUREMENT followed by WRITE g50v1
    NonLan,
    /// Master will directly WRITE g50v1 (absolute time) without delay measurement
    ///
    /// **WARNING**: This is a non-conformant workaround for outstations that do not support
    /// the DELAY_MEASURE function code. This method does NOT account for network latency
    /// and may result in inaccurate time synchronization. Use only when the outstation
    /// does not support standard time synchronization procedures.
    DirectWriteAbsTime,
}

/// struct recording which event classes are enabled
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EventClasses {
    /// enable Class 1
    pub class1: bool,
    /// enable Class 2
    pub class2: bool,
    /// enable Class 3
    pub class3: bool,
}

/// struct recording which event classes and class 0 are enabled
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Classes {
    /// enable class zero
    pub class0: bool,
    /// enabled event classes
    pub events: EventClasses,
}

/// Represents a single header in a WRITE request to modify dead-bands within the outstation
#[derive(Debug, Clone)]
pub struct DeadBandHeader {
    // hidden implementation
    pub(crate) inner: DeadBandHeaderVariants,
}

impl DeadBandHeader {
    /// Group 34 variation 1 with 8-bit index
    pub fn group34_var1_u8(dead_bands: Vec<(u8, u16)>) -> Self {
        let objects = objects(dead_bands, |value| Group34Var1 { value });
        Self::u8(DeadBands::V1(objects))
    }

    /// Group 34 variation 1 with 16-bit index
    pub fn group34_var1_u16(dead_bands: Vec<(u16, u16)>) -> Self {
        let objects = objects(dead_bands, |value| Group34Var1 { value });
        Self::u16(DeadBands::V1(objects))
    }

    /// Group 34 variation 2 with 8-bit index
    pub fn group34_var2_u8(dead_bands: Vec<(u8, u32)>) -> Self {
        let objects = objects(dead_bands, |value| Group34Var2 { value });
        Self::u8(DeadBands::V2(objects))
    }

    /// Group 34 variation 2 with 16-bit index
    pub fn group34_var2_u16(dead_bands: Vec<(u16, u32)>) -> Self {
        let objects = objects(dead_bands, |value| Group34Var2 { value });
        Self::u16(DeadBands::V2(objects))
    }

    /// Group 34 variation 3 with 8-bit index
    pub fn group34_var3_u8(dead_bands: Vec<(u8, f32)>) -> Self {
        let objects = objects(dead_bands, |value| Group34Var3 { value });
        Self::u8(DeadBands::V3(objects))
    }

    /// Group 34 variation 3 with 16-bit index
    pub fn group34_var3_u16(dead_bands: Vec<(u16, f32)>) -> Self {
        let objects = objects(dead_bands, |value| Group34Var3 { value });
        Self::u16(DeadBands::V3(objects))
    }

    fn u8(dead_bands: DeadBands<u8>) -> Self {
        Self {
            inner: DeadBandHeaderVariants::U8(dead_bands),
        }
    }

    fn u16(dead_bands: DeadBands<u16>) -> Self {
        Self {
            inner: DeadBandHeaderVariants::U16(dead_bands),
        }
    }
}

/// The objects for (index, value) pairs, each paired with its index
fn objects<I, T, V>(dead_bands: Vec<(I, T)>, object: impl Fn(T) -> V) -> Vec<(V, I)> {
    dead_bands
        .into_iter()
        .map(|(index, value)| (object(value), index))
        .collect()
}

/// A header of dead-bands, by the width of its indices
#[derive(Debug, Clone)]
pub(crate) enum DeadBandHeaderVariants {
    /// 8-bit indices
    U8(DeadBands<u8>),
    /// 16-bit indices
    U16(DeadBands<u16>),
}

/// The dead-bands of a header, by variation
#[derive(Debug, Clone)]
pub(crate) enum DeadBands<I> {
    /// Group 34 variation 1
    V1(Vec<(Group34Var1, I)>),
    /// Group 34 variation 2
    V2(Vec<(Group34Var2, I)>),
    /// Group 34 variation 3
    V3(Vec<(Group34Var3, I)>),
}

impl EventClasses {
    /// construct an `EventClasses` from its fields
    pub fn new(class1: bool, class2: bool, class3: bool) -> Self {
        Self {
            class1,
            class2,
            class3,
        }
    }

    /// test if any of the event classes are enabled
    pub fn any(self) -> bool {
        self.class1 || self.class2 || self.class3
    }

    /// construct an `EventClasses` with all three classes enabled
    pub const fn all() -> Self {
        Self {
            class1: true,
            class2: true,
            class3: true,
        }
    }

    /// construct an `EventClasses` with all three classes disabled
    pub const fn none() -> Self {
        Self {
            class1: false,
            class2: false,
            class3: false,
        }
    }

    pub(crate) fn write(self, writer: &mut HeaderWriter) -> Result<(), scursor::WriteError> {
        Classes::new(false, self).write(writer)
    }
}

impl BitAnd for EventClasses {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self::new(
            self.class1 && rhs.class1,
            self.class2 && rhs.class2,
            self.class3 && rhs.class3,
        )
    }
}

impl Classes {
    /// construct a `Classes` from its fields
    pub const fn new(class0: bool, events: EventClasses) -> Self {
        Self { class0, events }
    }

    /// construct a `Classes` with everything enabled
    pub const fn all() -> Self {
        Self::new(true, EventClasses::all())
    }

    /// construct a `Classes` with all events, without class 0.
    pub fn class123() -> Self {
        Self::new(false, EventClasses::all())
    }

    /// construct a `Classes` with class 0 and no events
    pub fn class0() -> Self {
        Self::new(true, EventClasses::none())
    }

    /// construct a `Classes` with nothing enabled
    pub fn none() -> Self {
        Self::new(false, EventClasses::none())
    }

    /// test if any classes (0/1/2/3) are enabled
    pub(crate) fn any(&self) -> bool {
        self.class0 || self.events.any()
    }

    pub(crate) fn write(self, writer: &mut HeaderWriter) -> Result<(), scursor::WriteError> {
        for variation in self.variations() {
            writer.write_all_objects_header(variation)?;
        }
        Ok(())
    }

    /// the class variations to read, events in classes 1, 2 and 3 first, then class 0
    fn variations(self) -> impl Iterator<Item = Variation> {
        [
            (self.events.class1, Variation::Group60Var2),
            (self.events.class2, Variation::Group60Var3),
            (self.events.class3, Variation::Group60Var4),
            (self.class0, Variation::Group60Var1),
        ]
        .into_iter()
        .filter_map(|(enabled, variation)| enabled.then_some(variation))
    }

    fn read_headers(self) -> impl Iterator<Item = ReadHeader> {
        self.variations()
            .map(|variation| ReadHeader::AllObjects { variation })
    }
}

/// The object headers of a READ, for one-time reads and polls
///
/// It holds only headers that name objects without carrying values, as a READ does. A request
/// that writes or freezes objects is a [`Request`]. The variation and qualifier of each header
/// aren't checked against what an outstation accepts in a READ, so a master can test how an
/// outstation answers any read.
///
/// Each `add_*` method consumes the request and returns it, so calls chain:
///
/// ```
/// # use dnp3_core::app::Variation;
/// # use dnp3_core::master::{Classes, ReadRequest};
/// let request = ReadRequest::new()
///     .add_classes(Classes::class123())
///     .add_all_objects(Variation::Group40Var0);
/// ```
#[derive(Clone, Debug, Default)]
pub struct ReadRequest {
    inner: ReadInner,
}

/// Single headers and class scans are stored inline. Several headers are kept in `H`: a `Vec`
/// while a request is built, shared once a poll's request is frozen
#[derive(Clone, Debug, Default)]
enum ReadInner<H = Vec<ReadHeader>> {
    #[default]
    Empty,
    Single(ReadHeader),
    ClassScan(Classes),
    Multiple(H),
}

/// The READ of a poll, frozen when the poll is added. A request with several headers shares them,
/// so a run of the poll copies a reference to them instead of allocating.
#[derive(Clone, Debug)]
pub(crate) struct PollRequest(ReadInner<Arc<[ReadHeader]>>);

impl ReadRequest {
    /// Construct a request with no headers
    pub fn new() -> Self {
        Default::default()
    }

    /// Add headers for the specified classes: events in classes 1, 2 and 3, then class 0
    pub fn add_classes(self, classes: Classes) -> Self {
        let inner = match self.inner {
            ReadInner::Empty => ReadInner::ClassScan(classes),
            inner => {
                let mut headers = inner.into_headers();
                headers.extend(classes.read_headers());
                ReadInner::Multiple(headers)
            }
        };
        Self { inner }
    }

    /// Add an all objects header (0x06) with the specified variation
    pub fn add_all_objects(self, variation: Variation) -> Self {
        self.add(ReadHeader::AllObjects { variation })
    }

    /// Add an 8-bit start/stop header (0x00) with the specified variation
    pub fn add_one_byte_range(self, variation: Variation, start: u8, stop: u8) -> Self {
        self.add(ReadHeader::Range8 {
            variation,
            start,
            stop,
        })
    }

    /// Add a 16-bit start/stop header (0x01) with the specified variation
    pub fn add_two_byte_range(self, variation: Variation, start: u16, stop: u16) -> Self {
        self.add(ReadHeader::Range16 {
            variation,
            start,
            stop,
        })
    }

    /// Add an 8-bit limited count header (0x07) with the specified count and variation
    pub fn add_one_byte_limited_count(self, variation: Variation, count: u8) -> Self {
        self.add(ReadHeader::LimitedCount8 { variation, count })
    }

    /// Add a 16-bit limited count header (0x08) with the specified count and variation
    pub fn add_two_byte_limited_count(self, variation: Variation, count: u16) -> Self {
        self.add(ReadHeader::LimitedCount16 { variation, count })
    }

    /// Add a header that reads a device attribute (group 0) of a set
    pub fn add_device_attribute<T: Into<u8>>(self, variation: T, set: AttrSet) -> Self {
        self.add(ReadHeader::device_attribute(variation.into(), set))
    }

    pub(crate) fn format(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        self.inner.format(writer)
    }

    fn add(self, header: ReadHeader) -> Self {
        let inner = match self.inner {
            ReadInner::Empty => ReadInner::Single(header),
            inner => {
                let mut headers = inner.into_headers();
                headers.push(header);
                ReadInner::Multiple(headers)
            }
        };
        Self { inner }
    }
}

impl PollRequest {
    pub(crate) fn format(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        self.0.format(writer)
    }
}

/// A request built with class scans, such as `Classes::none()`, can hold no header or one in the
/// form for several: frozen, it holds them inline, as one built otherwise does
impl From<ReadRequest> for PollRequest {
    fn from(request: ReadRequest) -> Self {
        Self(match request.inner {
            ReadInner::Empty => ReadInner::Empty,
            ReadInner::Single(header) => ReadInner::Single(header),
            ReadInner::ClassScan(classes) => ReadInner::ClassScan(classes),
            ReadInner::Multiple(headers) => match headers.as_slice() {
                [] => ReadInner::Empty,
                [header] => ReadInner::Single(*header),
                _ => ReadInner::Multiple(Arc::from(headers)),
            },
        })
    }
}

impl<H: Deref<Target = [ReadHeader]>> ReadInner<H> {
    fn format(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        match self {
            ReadInner::Empty => {}
            ReadInner::Single(header) => {
                header.validate()?;
                header.format(writer)?;
            }
            ReadInner::ClassScan(classes) => classes.write(writer)?,
            ReadInner::Multiple(headers) => {
                for header in headers.iter() {
                    header.validate()?;
                }
                for header in headers.iter() {
                    header.format(writer)?;
                }
            }
        }
        Ok(())
    }
}

impl ReadInner {
    fn into_headers(self) -> Vec<ReadHeader> {
        match self {
            ReadInner::Empty => Vec::new(),
            ReadInner::Single(header) => vec![header],
            ReadInner::ClassScan(classes) => classes.read_headers().collect(),
            ReadInner::Multiple(headers) => headers,
        }
    }
}

/// The object headers of a request that expects an empty response, such as a WRITE or a FREEZE
///
/// It holds READ-style headers, which name the objects to freeze, as well as freeze times and
/// device attributes to write.
#[derive(Clone, Debug, Default)]
pub struct Request {
    headers: Vec<Header>,
}

#[derive(Clone, Debug)]
enum Header {
    Read(ReadHeader),
    TimeAndInterval(FreezeInterval),
    Attribute(OwnedAttribute),
}

impl Request {
    /// Construct a request with no headers
    pub fn new() -> Self {
        Default::default()
    }

    /// Add headers for the specified classes: events in classes 1, 2 and 3, then class 0
    pub fn add_classes(mut self, classes: Classes) -> Self {
        self.headers
            .extend(classes.read_headers().map(Header::Read));
        self
    }

    /// Add an all objects header (0x06) with the specified variation
    pub fn add_all_objects(self, variation: Variation) -> Self {
        self.add(Header::Read(ReadHeader::AllObjects { variation }))
    }

    /// Add an 8-bit start/stop header (0x00) with the specified variation
    pub fn add_one_byte_range(self, variation: Variation, start: u8, stop: u8) -> Self {
        self.add(Header::Read(ReadHeader::Range8 {
            variation,
            start,
            stop,
        }))
    }

    /// Add a 16-bit start/stop header (0x01) with the specified variation
    pub fn add_two_byte_range(self, variation: Variation, start: u16, stop: u16) -> Self {
        self.add(Header::Read(ReadHeader::Range16 {
            variation,
            start,
            stop,
        }))
    }

    /// Add an 8-bit limited count header (0x07) with the specified count and variation
    pub fn add_one_byte_limited_count(self, variation: Variation, count: u8) -> Self {
        self.add(Header::Read(ReadHeader::LimitedCount8 { variation, count }))
    }

    /// Add a 16-bit limited count header (0x08) with the specified count and variation
    pub fn add_two_byte_limited_count(self, variation: Variation, count: u16) -> Self {
        self.add(Header::Read(ReadHeader::LimitedCount16 {
            variation,
            count,
        }))
    }

    /// Add a limited count (0x07) with a single g50v2
    ///
    /// This is useful when constructing freeze-at-requests
    pub fn add_time_and_interval(self, time: Timestamp, interval_ms: u32) -> Self {
        self.add_freeze_interval(FreezeInterval::new(time, interval_ms))
    }

    /// Add a limited count (0x07) with a single g50v2
    ///
    /// This is useful when constructing freeze-at-requests
    ///
    /// This can also be accomplished using the `add_time_and_interval` method although
    /// this method provides cleaner semantics.
    pub fn add_freeze_interval(self, interval: FreezeInterval) -> Self {
        self.add(Header::TimeAndInterval(interval))
    }

    /// Add an attribute header that will be encoded using 0x00 - one byte start/stop
    pub fn add_attribute(self, attr: OwnedAttribute) -> Self {
        self.add(Header::Attribute(attr))
    }

    pub(crate) fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        for header in self.headers.iter() {
            header.validate()?;
        }

        for header in self.headers.iter() {
            header.format(writer)?;
        }
        Ok(())
    }

    fn add(mut self, header: Header) -> Self {
        self.headers.push(header);
        self
    }
}

impl Header {
    fn format(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        match self {
            Header::Read(x) => {
                x.format(writer)?;
            }
            Header::TimeAndInterval(x) => {
                let g50v2: Group50Var2 = <FreezeInterval as Into<Group50Var2>>::into(*x);
                writer.write_count_of_one(g50v2)?;
            }
            Header::Attribute(x) => {
                writer.write_attribute(x)?;
            }
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), BadEncoding> {
        match self {
            Header::Read(x) => x.validate(),
            Header::TimeAndInterval(_) => Ok(()),
            Header::Attribute(x) => x.check_encodable().map_err(BadEncoding::Attribute),
        }
    }
}

/// A header that names objects without carrying values, as in a READ
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ReadHeader {
    Range8 {
        variation: Variation,
        start: u8,
        stop: u8,
    },
    Range16 {
        variation: Variation,
        start: u16,
        stop: u16,
    },
    AllObjects {
        variation: Variation,
    },
    LimitedCount8 {
        variation: Variation,
        count: u8,
    },
    LimitedCount16 {
        variation: Variation,
        count: u16,
    },
}

impl ReadHeader {
    fn device_attribute(variation: u8, set: AttrSet) -> Self {
        let set = set.value();
        ReadHeader::Range8 {
            variation: Group0(variation),
            start: set,
            stop: set,
        }
    }

    fn variation(self) -> Variation {
        match self {
            ReadHeader::Range8 { variation, .. }
            | ReadHeader::Range16 { variation, .. }
            | ReadHeader::AllObjects { variation }
            | ReadHeader::LimitedCount8 { variation, .. }
            | ReadHeader::LimitedCount16 { variation, .. } => variation,
        }
    }

    /// The variation must name an object: `Group0(0)` writes g0v0, which names none
    fn validate(self) -> Result<(), BadEncoding> {
        let variation = self.variation();
        let (group, var) = variation.to_group_and_var();
        match Variation::lookup(group, var) {
            Some(_) => Ok(()),
            None => Err(BadEncoding::UndefinedVariation(variation)),
        }
    }

    fn format(self, writer: &mut HeaderWriter) -> Result<(), scursor::WriteError> {
        match self {
            ReadHeader::Range8 {
                variation,
                start,
                stop,
            } => writer.write_range_only(variation, start, stop),
            ReadHeader::Range16 {
                variation,
                start,
                stop,
            } => writer.write_range_only(variation, start, stop),
            ReadHeader::AllObjects { variation } => writer.write_all_objects_header(variation),
            ReadHeader::LimitedCount8 { variation, count } => {
                writer.write_limited_count(variation, count)
            }
            ReadHeader::LimitedCount16 { variation, count } => {
                writer.write_limited_count(variation, count)
            }
        }
    }
}

/// A header of commands with a one-byte or two-byte count and index prefix
#[derive(Clone)]
pub(crate) enum CommandHeader {
    U8(CommandItems<u8>),
    U16(CommandItems<u16>),
}

/// The commands in a header, by object type
#[derive(Clone)]
pub(crate) enum CommandItems<I> {
    G12V1(Vec<(Group12Var1, I)>),
    G41V1(Vec<(Group41Var1, I)>),
    G41V2(Vec<(Group41Var2, I)>),
    G41V3(Vec<(Group41Var3, I)>),
    G41V4(Vec<(Group41Var4, I)>),
}

/// A command object that `CommandBuilder` adds to a header of its type
pub(crate) trait Command: CommandObject {
    /// a header of `items`
    fn header<I>(items: Vec<(Self, I)>) -> CommandItems<I>;

    /// the items of `header` if it's of this type
    fn items<I>(header: &mut CommandItems<I>) -> Option<&mut Vec<(Self, I)>>;
}

/// An index width that `CommandBuilder` addresses commands with
pub(crate) trait CommandIndex: Index {
    /// a header of `items`
    fn header(items: CommandItems<Self>) -> CommandHeader;

    /// the items of `header` if it has this index width
    fn items(header: &mut CommandHeader) -> Option<&mut CommandItems<Self>>;
}

impl Command for Group12Var1 {
    fn header<I>(items: Vec<(Self, I)>) -> CommandItems<I> {
        CommandItems::G12V1(items)
    }

    fn items<I>(header: &mut CommandItems<I>) -> Option<&mut Vec<(Self, I)>> {
        match header {
            CommandItems::G12V1(items) => Some(items),
            _ => None,
        }
    }
}

impl Command for Group41Var1 {
    fn header<I>(items: Vec<(Self, I)>) -> CommandItems<I> {
        CommandItems::G41V1(items)
    }

    fn items<I>(header: &mut CommandItems<I>) -> Option<&mut Vec<(Self, I)>> {
        match header {
            CommandItems::G41V1(items) => Some(items),
            _ => None,
        }
    }
}

impl Command for Group41Var2 {
    fn header<I>(items: Vec<(Self, I)>) -> CommandItems<I> {
        CommandItems::G41V2(items)
    }

    fn items<I>(header: &mut CommandItems<I>) -> Option<&mut Vec<(Self, I)>> {
        match header {
            CommandItems::G41V2(items) => Some(items),
            _ => None,
        }
    }
}

impl Command for Group41Var3 {
    fn header<I>(items: Vec<(Self, I)>) -> CommandItems<I> {
        CommandItems::G41V3(items)
    }

    fn items<I>(header: &mut CommandItems<I>) -> Option<&mut Vec<(Self, I)>> {
        match header {
            CommandItems::G41V3(items) => Some(items),
            _ => None,
        }
    }
}

impl Command for Group41Var4 {
    fn header<I>(items: Vec<(Self, I)>) -> CommandItems<I> {
        CommandItems::G41V4(items)
    }

    fn items<I>(header: &mut CommandItems<I>) -> Option<&mut Vec<(Self, I)>> {
        match header {
            CommandItems::G41V4(items) => Some(items),
            _ => None,
        }
    }
}

impl CommandIndex for u8 {
    fn header(items: CommandItems<Self>) -> CommandHeader {
        CommandHeader::U8(items)
    }

    fn items(header: &mut CommandHeader) -> Option<&mut CommandItems<Self>> {
        match header {
            CommandHeader::U8(items) => Some(items),
            CommandHeader::U16(_) => None,
        }
    }
}

impl CommandIndex for u16 {
    fn header(items: CommandItems<Self>) -> CommandHeader {
        CommandHeader::U16(items)
    }

    fn items(header: &mut CommandHeader) -> Option<&mut CommandItems<Self>> {
        match header {
            CommandHeader::U8(_) => None,
            CommandHeader::U16(items) => Some(items),
        }
    }
}

/// Collection of command headers sent from the master API
pub struct CommandHeaders {
    headers: Vec<CommandHeader>,
}

impl core::fmt::Debug for CommandHeaders {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CommandHeaders")
            .field("num_headers", &self.headers.len())
            .finish()
    }
}

impl CommandHeaders {
    pub(crate) fn single(header: CommandHeader) -> Self {
        Self {
            headers: vec![header],
        }
    }

    pub(crate) fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        for header in self.headers.iter() {
            header.validate()?;
        }

        for header in self.headers.iter() {
            header.write(writer)?;
        }

        Ok(())
    }

    pub(crate) fn compare(&self, headers: HeaderCollection) -> Result<(), CommandResponseError> {
        let mut iter = headers.iter();

        for sent in &self.headers {
            match iter.next() {
                None => return Err(CommandResponseError::HeaderCountMismatch),
                Some(received) => sent.compare(received)?,
            }
        }

        if iter.next().is_some() {
            return Err(CommandResponseError::HeaderCountMismatch);
        }

        Ok(())
    }
}

/// Builder object used to create a [CommandHeaders]
#[derive(Clone)]
pub struct CommandBuilder {
    headers: Vec<CommandHeader>,
    partial: Option<CommandHeader>,
}

impl core::fmt::Debug for CommandBuilder {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CommandBuilder")
            .field("num_headers", &self.headers.len())
            .finish_non_exhaustive()
    }
}

/// Trait that provides builder support for a particular command type
pub trait CommandSupport<T> {
    /// add a command using one byte addressing
    fn add_u8(&mut self, command: T, index: u8);
    /// add a command using two byte addressing
    fn add_u16(&mut self, command: T, index: u16);
    /// construct a `CommandHeaders` instance consisting of single command with one byte addressing
    fn single_header_u8(command: T, index: u8) -> CommandHeaders;
    /// construct a `CommandHeaders` instance consisting of single command with two byte addressing
    fn single_header_u16(command: T, index: u16) -> CommandHeaders;
}

impl CommandBuilder {
    /// construct a new `CommandBuilder` instance
    pub fn new() -> Self {
        Self {
            headers: Vec::new(),
            partial: None,
        }
    }

    /// Manually complete any partially built header.
    ///
    /// This allows for building multiple headers of the same type,
    /// e.g. two g12v1 values in two separate headers
    pub fn finish_header(&mut self) {
        if let Some(header) = self.partial.take() {
            self.headers.push(header);
        }
    }

    /// Add the command to the partial header if it has the same type and index width, otherwise
    /// finish that header and start another
    fn push<C: Command, I: CommandIndex>(&mut self, command: C, index: I) {
        if let Some(items) = self.partial.as_mut().and_then(I::items).and_then(C::items) {
            items.push((command, index));
        } else {
            self.finish_header();
            self.partial = Some(CommandHeader::new(command, index));
        }
    }

    /// Consume the instance and return a fully built `CommandHeaders`
    pub fn build(mut self) -> CommandHeaders {
        self.finish_header();
        CommandHeaders {
            headers: self.headers,
        }
    }
}

impl CommandSupport<Group12Var1> for CommandBuilder {
    fn add_u8(&mut self, command: Group12Var1, index: u8) {
        self.push(command, index);
    }

    fn add_u16(&mut self, command: Group12Var1, index: u16) {
        self.push(command, index);
    }

    fn single_header_u8(command: Group12Var1, index: u8) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }

    fn single_header_u16(command: Group12Var1, index: u16) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }
}

impl CommandSupport<Group41Var1> for CommandBuilder {
    fn add_u8(&mut self, command: Group41Var1, index: u8) {
        self.push(command, index);
    }

    fn add_u16(&mut self, command: Group41Var1, index: u16) {
        self.push(command, index);
    }

    fn single_header_u8(command: Group41Var1, index: u8) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }

    fn single_header_u16(command: Group41Var1, index: u16) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }
}

impl CommandSupport<Group41Var2> for CommandBuilder {
    fn add_u8(&mut self, command: Group41Var2, index: u8) {
        self.push(command, index);
    }

    fn add_u16(&mut self, command: Group41Var2, index: u16) {
        self.push(command, index);
    }

    fn single_header_u8(command: Group41Var2, index: u8) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }

    fn single_header_u16(command: Group41Var2, index: u16) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }
}

impl CommandSupport<Group41Var3> for CommandBuilder {
    fn add_u8(&mut self, command: Group41Var3, index: u8) {
        self.push(command, index);
    }

    fn add_u16(&mut self, command: Group41Var3, index: u16) {
        self.push(command, index);
    }

    fn single_header_u8(command: Group41Var3, index: u8) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }

    fn single_header_u16(command: Group41Var3, index: u16) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }
}

impl CommandSupport<Group41Var4> for CommandBuilder {
    fn add_u8(&mut self, command: Group41Var4, index: u8) {
        self.push(command, index);
    }

    fn add_u16(&mut self, command: Group41Var4, index: u16) {
        self.push(command, index);
    }

    fn single_header_u8(command: Group41Var4, index: u8) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }

    fn single_header_u16(command: Group41Var4, index: u16) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }
}

impl Default for CommandBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandHeader {
    /// a header of one command
    pub(crate) fn new<C: Command, I: CommandIndex>(command: C, index: I) -> Self {
        I::header(C::header(vec![(command, index)]))
    }

    fn validate(&self) -> Result<(), BadEncoding> {
        match self {
            CommandHeader::U8(items) => items.validate(),
            CommandHeader::U16(items) => items.validate(),
        }
    }

    pub(crate) fn write(&self, writer: &mut HeaderWriter) -> Result<(), scursor::WriteError> {
        match self {
            CommandHeader::U8(items) => items.write(writer),
            CommandHeader::U16(items) => items.write(writer),
        }
    }

    pub(crate) fn compare(&self, response: ObjectHeader) -> Result<(), CommandResponseError> {
        match (self, response) {
            (CommandHeader::U8(items), ObjectHeader::CountAndPrefix8(_, objects)) => {
                items.compare(objects)
            }
            (CommandHeader::U16(items), ObjectHeader::CountAndPrefix16(_, objects)) => {
                items.compare(objects)
            }
            _ => Err(CommandResponseError::HeaderTypeMismatch),
        }
    }
}

impl<I: Index> CommandItems<I> {
    fn validate(&self) -> Result<(), BadEncoding> {
        match self {
            CommandItems::G12V1(items) => {
                match items.iter().find(|(x, _)| !x.code.is_canonical()) {
                    Some((x, _)) => Err(BadEncoding::ControlCode(x.code)),
                    None => Ok(()),
                }
            }
            CommandItems::G41V1(_)
            | CommandItems::G41V2(_)
            | CommandItems::G41V3(_)
            | CommandItems::G41V4(_) => Ok(()),
        }
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), scursor::WriteError> {
        match self {
            CommandItems::G12V1(items) => writer.write_prefixed_items(items.iter()),
            CommandItems::G41V1(items) => writer.write_prefixed_items(items.iter()),
            CommandItems::G41V2(items) => writer.write_prefixed_items(items.iter()),
            CommandItems::G41V3(items) => writer.write_prefixed_items(items.iter()),
            CommandItems::G41V4(items) => writer.write_prefixed_items(items.iter()),
        }
    }

    fn compare(&self, response: PrefixedVariation<I>) -> Result<(), CommandResponseError> {
        match (self, response) {
            (CommandItems::G12V1(items), PrefixedVariation::Group12Var1(seq)) => {
                compare_items(seq, items)
            }
            (CommandItems::G41V1(items), PrefixedVariation::Group41Var1(seq)) => {
                compare_items(seq, items)
            }
            (CommandItems::G41V2(items), PrefixedVariation::Group41Var2(seq)) => {
                compare_items(seq, items)
            }
            (CommandItems::G41V3(items), PrefixedVariation::Group41Var3(seq)) => {
                compare_items(seq, items)
            }
            (CommandItems::G41V4(items), PrefixedVariation::Group41Var4(seq)) => {
                compare_items(seq, items)
            }
            _ => Err(CommandResponseError::HeaderTypeMismatch),
        }
    }
}

fn compare_items<V, I>(
    seq: CountSequence<'_, Prefix<I, V>>,
    sent: &[(V, I)],
) -> Result<(), CommandResponseError>
where
    V: CommandObject,
    I: Index,
{
    let mut received = seq.iter();

    for item in sent {
        match received.next() {
            None => return Err(CommandResponseError::ObjectCountMismatch),
            Some(x) => {
                if x.value.status() != CommandStatus::Success {
                    return Err(CommandResponseError::BadStatus(x.value.status()));
                }
                if x.index != item.1 || !x.value.echoes(&item.0) {
                    return Err(CommandResponseError::ObjectValueMismatch);
                }
            }
        }
    }

    if received.next().is_some() {
        return Err(CommandResponseError::ObjectCountMismatch);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::parse::options::ParseOptions;
    use crate::app::FunctionCode;
    use scursor::WriteCursor;

    fn check(
        sent: &CommandHeader,
        echo: &CommandHeader,
        expected: Result<(), CommandResponseError>,
    ) {
        let mut buffer = [0u8; 64];
        let mut cursor = WriteCursor::new(&mut buffer);
        echo.write(&mut HeaderWriter::new(&mut cursor)).unwrap();
        let headers = HeaderCollection::parse(
            ParseOptions::default(),
            FunctionCode::Response,
            cursor.written(),
        )
        .unwrap();
        assert_eq!(
            CommandHeaders::single(sent.clone()).compare(headers),
            expected
        );
    }

    const OTHER_NAN_F32: f32 = f32::from_bits(0x7FC0_0001);
    const OTHER_NAN_F64: f64 = f64::from_bits(0x7FF8_0000_0000_0001);

    /// a sent command and its echo, with 1-byte and then 2-byte addressing
    fn echo_pairs<C: Command>(sent: C, echo: C) -> [(CommandHeader, CommandHeader); 2] {
        [
            (CommandHeader::new(sent, 3u8), CommandHeader::new(echo, 3u8)),
            (
                CommandHeader::new(sent, 259u16),
                CommandHeader::new(echo, 259u16),
            ),
        ]
    }

    /// each pair of g41v3 and g41v4 values, with both index widths
    fn float_pairs(
        values: &[(f32, f32)],
        values64: &[(f64, f64)],
    ) -> Vec<(CommandHeader, CommandHeader)> {
        values
            .iter()
            .flat_map(|&(sent, echo)| echo_pairs(Group41Var3::new(sent), Group41Var3::new(echo)))
            .chain(values64.iter().flat_map(|&(sent, echo)| {
                echo_pairs(Group41Var4::new(sent), Group41Var4::new(echo))
            }))
            .collect()
    }

    #[test]
    fn exact_nan_echo_matches() {
        assert_ne!(f32::NAN.to_bits(), OTHER_NAN_F32.to_bits());
        assert_ne!(f64::NAN.to_bits(), OTHER_NAN_F64.to_bits());
        let pairs = float_pairs(
            &[(f32::NAN, f32::NAN), (OTHER_NAN_F32, OTHER_NAN_F32)],
            &[(f64::NAN, f64::NAN), (OTHER_NAN_F64, OTHER_NAN_F64)],
        );
        assert_eq!(pairs.len(), 8);
        for (sent, echo) in pairs {
            check(&sent, &echo, Ok(()));
        }
    }

    #[test]
    fn changed_float_value_is_an_object_value_mismatch() {
        let pairs = float_pairs(
            &[
                (2.5, 3.5),
                (f32::NAN, 2.5),
                (2.5, f32::NAN),
                (f32::NAN, OTHER_NAN_F32),
            ],
            &[
                (2.5, 3.5),
                (f64::NAN, 2.5),
                (2.5, f64::NAN),
                (f64::NAN, OTHER_NAN_F64),
            ],
        );
        assert_eq!(pairs.len(), 16);
        for (sent, echo) in pairs {
            check(&sent, &echo, Err(CommandResponseError::ObjectValueMismatch));
        }
    }

    #[test]
    fn echo_with_the_other_signed_zero_is_an_object_value_mismatch() {
        let pairs = float_pairs(&[(0.0, -0.0), (-0.0, 0.0)], &[(0.0, -0.0), (-0.0, 0.0)]);
        assert_eq!(pairs.len(), 8);
        for (sent, echo) in pairs {
            check(&sent, &echo, Err(CommandResponseError::ObjectValueMismatch));
        }
    }

    #[test]
    fn attribute_with_a_variation_that_cannot_carry_a_value_leaves_the_cursor_untouched() {
        use crate::app::attr::{var, BadAttribute, OwnedAttrValue};

        let request = |variation| {
            Request::new()
                .add_all_objects(Variation::Group60Var1)
                .add_attribute(OwnedAttribute::new(
                    AttrSet::Default,
                    variation,
                    OwnedAttrValue::UnsignedInt(0),
                ))
        };

        for variation in [
            0,
            var::ALL_ATTRIBUTES_REQUEST,
            var::LIST_OF_ATTRIBUTE_VARIATIONS,
        ] {
            let mut buffer = [0u8; 64];
            let mut cursor = WriteCursor::new(&mut buffer);
            cursor.write_u8(0xAA).unwrap();

            assert_eq!(
                request(variation).write(&mut HeaderWriter::new(&mut cursor)),
                Err(BadEncoding::Attribute(BadAttribute::BadVariation(variation)).into())
            );
            assert_eq!(cursor.written(), &[0xAA]);
        }

        let mut buffer = [0u8; 64];
        let mut cursor = WriteCursor::new(&mut buffer);
        request(var::DEVICE_MANUFACTURER_NAME)
            .write(&mut HeaderWriter::new(&mut cursor))
            .unwrap();
        assert_eq!(
            cursor.written(),
            &[60, 1, 0x06, 0, 252, 0x00, 0, 0, 2, 1, 0]
        );
    }

    #[test]
    fn read_of_group0_var0_leaves_the_cursor_untouched() {
        const G0V0: Variation = Variation::Group0(0);
        let expected: Result<(), TaskErrorDetail> =
            Err(BadEncoding::UndefinedVariation(G0V0).into());

        let valid = || ReadRequest::new().add_all_objects(Variation::Group60Var1);
        for request in [
            ReadRequest::new().add_all_objects(G0V0),
            ReadRequest::new().add_one_byte_range(G0V0, 1, 2),
            ReadRequest::new().add_two_byte_range(G0V0, 1, 2),
            ReadRequest::new().add_one_byte_limited_count(G0V0, 1),
            ReadRequest::new().add_two_byte_limited_count(G0V0, 1),
            valid().add_all_objects(G0V0),
            valid().add_one_byte_range(G0V0, 1, 2),
            valid().add_two_byte_range(G0V0, 1, 2),
            valid().add_one_byte_limited_count(G0V0, 1),
            valid().add_two_byte_limited_count(G0V0, 1),
        ] {
            let mut buffer = [0u8; 64];
            let mut cursor = WriteCursor::new(&mut buffer);
            cursor.write_u8(0xAA).unwrap();
            assert_eq!(
                request.format(&mut HeaderWriter::new(&mut cursor)),
                expected,
                "{request:?}"
            );
            assert_eq!(cursor.written(), &[0xAA], "{request:?}");
        }

        let valid = || Request::new().add_all_objects(Variation::Group60Var1);
        for request in [
            valid().add_all_objects(G0V0),
            valid().add_one_byte_range(G0V0, 1, 2),
            valid().add_two_byte_range(G0V0, 1, 2),
            valid().add_one_byte_limited_count(G0V0, 1),
            valid().add_two_byte_limited_count(G0V0, 1),
        ] {
            let mut buffer = [0u8; 64];
            let mut cursor = WriteCursor::new(&mut buffer);
            cursor.write_u8(0xAA).unwrap();
            assert_eq!(
                request.write(&mut HeaderWriter::new(&mut cursor)),
                expected,
                "{request:?}"
            );
            assert_eq!(cursor.written(), &[0xAA], "{request:?}");
        }
    }

    mod round_trip {
        //! READ requests and `Request` headers as the master writes them, against oracles
        //! that share no code with it: a hand encoding of each header (`model_request`,
        //! `model_header`, `Qualifier::bytes`, `freeze_bytes`), and for which headers the
        //! outstation accepts, the READ table `read_accepts` in
        //! `app/parse/header_identity_tests.rs`, written apart from the parser. The outstation's
        //! parser reads the bytes back as a second check.
        //!
        //! Generated: for each qualifier kind, variations a READ accepts with it, less often ones
        //! it doesn't, and rarely g0v0, in any header position, with groups 0, 110 and 111 no more
        //! likely than the others; one and two-byte ranges, with single indices and the ends more
        //! likely; one and two-byte counts, with 0, 1, 255 and the maximum more likely; READ
        //! requests of up to six headers, device attribute reads and class scans of any classes,
        //! added in any order to an empty request; a `Request` of up to five READ headers, class
        //! headers and g50v2 freeze times, with a time and interval of 0 or any value.
        //!
        //! Not generated: a group and variation that isn't a `Variation`, attribute headers in a
        //! `Request` (see `app/attr.rs` and the attribute example above), and requests
        //! longer than the write buffer.

        use super::*;
        use crate::app::gen::count::CountVariation;
        use crate::app::parse::header_identity_tests::{read_accepts, ReadKind};
        use crate::app::parse::parser::{ReadQualifier, Width};
        use crate::app::{ObjectParseError, QualifierCode};

        use proptest::prelude::*;

        /// The qualifier of a READ header as the master should write it
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Qualifier {
            AllObjects,
            Range8(u8, u8),
            Range16(u16, u16),
            Count8(u8),
            Count16(u16),
        }

        impl Qualifier {
            fn code(self) -> QualifierCode {
                match self {
                    Qualifier::AllObjects => QualifierCode::AllObjects,
                    Qualifier::Range8(..) => QualifierCode::Range8,
                    Qualifier::Range16(..) => QualifierCode::Range16,
                    Qualifier::Count8(_) => QualifierCode::Count8,
                    Qualifier::Count16(_) => QualifierCode::Count16,
                }
            }

            /// the qualifier byte, then the start and stop or the count
            fn bytes(self) -> Vec<u8> {
                match self {
                    Qualifier::AllObjects => vec![0x06],
                    Qualifier::Range8(start, stop) => vec![0x00, start, stop],
                    Qualifier::Range16(start, stop) => {
                        [&[0x01][..], &start.to_le_bytes(), &stop.to_le_bytes()].concat()
                    }
                    Qualifier::Count8(count) => vec![0x07, count],
                    Qualifier::Count16(count) => [&[0x08][..], &count.to_le_bytes()].concat(),
                }
            }

            fn parsed(qualifier: ReadQualifier) -> Self {
                let narrow = |x: u16| u8::try_from(x).unwrap();
                match qualifier {
                    ReadQualifier::AllObjects => Qualifier::AllObjects,
                    ReadQualifier::Range(Width::One, range) => {
                        Qualifier::Range8(narrow(range.get_start()), narrow(range.get_stop()))
                    }
                    ReadQualifier::Range(Width::Two, range) => {
                        Qualifier::Range16(range.get_start(), range.get_stop())
                    }
                    ReadQualifier::Count(Width::One, count) => Qualifier::Count8(narrow(count)),
                    ReadQualifier::Count(Width::Two, count) => Qualifier::Count16(count),
                }
            }
        }

        /// A READ header: the group and variation on the wire, and the qualifier
        type ModelHeader = ((u8, u8), Qualifier);

        fn model_header(header: ReadHeader) -> ModelHeader {
            let (variation, qualifier) = match header {
                ReadHeader::Range8 {
                    variation,
                    start,
                    stop,
                } => (variation, Qualifier::Range8(start, stop)),
                ReadHeader::Range16 {
                    variation,
                    start,
                    stop,
                } => (variation, Qualifier::Range16(start, stop)),
                ReadHeader::AllObjects { variation } => (variation, Qualifier::AllObjects),
                ReadHeader::LimitedCount8 { variation, count } => {
                    (variation, Qualifier::Count8(count))
                }
                ReadHeader::LimitedCount16 { variation, count } => {
                    (variation, Qualifier::Count16(count))
                }
            };
            (variation.to_group_and_var(), qualifier)
        }

        /// A header, or the headers for classes, that a READ request adds
        #[derive(Clone, Copy, Debug)]
        enum ReadOp {
            Header(ReadHeader),
            /// the variation and set of a device attribute read
            DeviceAttribute(u8, u8),
            Classes(Classes),
        }

        fn model_op(op: ReadOp) -> Vec<ModelHeader> {
            match op {
                ReadOp::Header(header) => vec![model_header(header)],
                ReadOp::DeviceAttribute(variation, set) => {
                    vec![((0, variation), Qualifier::Range8(set, set))]
                }
                // the event classes first, then class 0
                ReadOp::Classes(classes) => [
                    (classes.events.class1, (60, 2)),
                    (classes.events.class2, (60, 3)),
                    (classes.events.class3, (60, 4)),
                    (classes.class0, (60, 1)),
                ]
                .into_iter()
                .filter(|(enabled, _)| *enabled)
                .map(|(_, group_var)| (group_var, Qualifier::AllObjects))
                .collect(),
            }
        }

        fn model_request(ops: &[ReadOp]) -> Vec<ModelHeader> {
            ops.iter().copied().flat_map(model_op).collect()
        }

        /// the request built through the public add method for each op
        fn build_request(ops: &[ReadOp]) -> ReadRequest {
            ops.iter()
                .fold(ReadRequest::new(), |request, op| match *op {
                    ReadOp::Classes(classes) => request.add_classes(classes),
                    ReadOp::DeviceAttribute(variation, set) => {
                        request.add_device_attribute(variation, AttrSet::new(set))
                    }
                    ReadOp::Header(ReadHeader::Range8 {
                        variation,
                        start,
                        stop,
                    }) => request.add_one_byte_range(variation, start, stop),
                    ReadOp::Header(ReadHeader::Range16 {
                        variation,
                        start,
                        stop,
                    }) => request.add_two_byte_range(variation, start, stop),
                    ReadOp::Header(ReadHeader::AllObjects { variation }) => {
                        request.add_all_objects(variation)
                    }
                    ReadOp::Header(ReadHeader::LimitedCount8 { variation, count }) => {
                        request.add_one_byte_limited_count(variation, count)
                    }
                    ReadOp::Header(ReadHeader::LimitedCount16 { variation, count }) => {
                        request.add_two_byte_limited_count(variation, count)
                    }
                })
        }

        fn model_bytes(&((group, var), qualifier): &ModelHeader) -> Vec<u8> {
            [vec![group, var], qualifier.bytes()].concat()
        }

        /// The headers of a READ request as the outstation parses them
        fn parse_read(bytes: &[u8]) -> Result<Vec<ModelHeader>, ObjectParseError> {
            HeaderCollection::parse(ParseOptions::default(), FunctionCode::Read, bytes)
                .map(read_headers)
        }

        /// the headers of a parsed READ request; the iterator stays exhausted once it ends
        fn read_headers(headers: HeaderCollection) -> Vec<ModelHeader> {
            let mut iter = headers.iter();
            let parsed = iter
                .by_ref()
                .map(|header| match header {
                    ObjectHeader::Read(variation, qualifier) => {
                        (variation.to_group_and_var(), Qualifier::parsed(qualifier))
                    }
                    other => panic!("not a READ header: {other:?}"),
                })
                .collect();
            assert!(iter.next().is_none());
            assert!(iter.next().is_none());
            parsed
        }

        impl Qualifier {
            fn kind(self) -> ReadKind {
                match self {
                    Qualifier::AllObjects => ReadKind::AllObjects,
                    Qualifier::Range8(..) | Qualifier::Range16(..) => ReadKind::Range,
                    Qualifier::Count8(_) | Qualifier::Count16(_) => ReadKind::Count,
                }
            }
        }

        /// what the outstation should parse from the header alone
        fn expected(header: &ModelHeader) -> Result<ModelHeader, ObjectParseError> {
            let ((group, var), qualifier) = *header;
            match Variation::lookup(group, var) {
                None => Err(ObjectParseError::UnknownGroupVariation(group, var)),
                Some(variation) if read_accepts(qualifier.kind(), variation) => Ok(*header),
                Some(variation) => Err(ObjectParseError::InvalidQualifierForVariation(
                    variation,
                    qualifier.code(),
                )),
            }
        }

        /// one of the variations, with groups 0, 110 and 111, which have a variation for every
        /// byte, no more likely than the others
        fn one_of(variations: Vec<Variation>) -> impl Strategy<Value = Variation> {
            let (strings, others): (Vec<Variation>, Vec<Variation>) = variations
                .into_iter()
                .partition(|v| matches!(v.to_group_and_var().0, 0 | 110 | 111));
            prop_oneof![
                3 => prop::sample::select(others),
                1 => prop::sample::select(strings),
            ]
        }

        /// a variation a READ accepts with this kind of qualifier, less often one it doesn't, and
        /// rarely g0v0, which names no object, so the master can't write it
        fn variation(kind: ReadKind) -> impl Strategy<Value = Variation> {
            let (accepted, rejected): (Vec<Variation>, Vec<Variation>) =
                Variation::all().partition(|v| read_accepts(kind, *v));
            prop_oneof![
                12 => one_of(accepted),
                4 => one_of(rejected),
                1 => Just(Variation::Group0(0)),
            ]
        }

        /// a start and stop, with single indices, the whole range and its ends more likely
        fn range<T>(max: T) -> impl Strategy<Value = (T, T)>
        where
            T: Arbitrary + Copy + Ord + Default + core::fmt::Debug + 'static,
        {
            let zero = T::default();
            prop_oneof![
                2 => (any::<T>(), any::<T>()).prop_map(|(a, b)| (a.min(b), a.max(b))),
                1 => any::<T>().prop_map(|a| (a, a)),
                1 => prop::sample::select(vec![(zero, zero), (zero, max), (max, max)]),
            ]
        }

        /// a count, with these boundary values more likely
        fn count<T>(boundaries: Vec<T>) -> impl Strategy<Value = T>
        where
            T: Arbitrary + Clone + core::fmt::Debug + 'static,
        {
            prop_oneof![
                2 => any::<T>(),
                1 => prop::sample::select(boundaries),
            ]
        }

        fn read_header() -> impl Strategy<Value = ReadHeader> {
            prop_oneof![
                (variation(ReadKind::Range), range(u8::MAX)).prop_map(
                    |(variation, (start, stop))| {
                        ReadHeader::Range8 {
                            variation,
                            start,
                            stop,
                        }
                    }
                ),
                (variation(ReadKind::Range), range(u16::MAX)).prop_map(
                    |(variation, (start, stop))| ReadHeader::Range16 {
                        variation,
                        start,
                        stop,
                    }
                ),
                variation(ReadKind::AllObjects)
                    .prop_map(|variation| ReadHeader::AllObjects { variation }),
                (variation(ReadKind::Count), count(vec![0, 1, u8::MAX]))
                    .prop_map(|(variation, count)| ReadHeader::LimitedCount8 { variation, count }),
                (
                    variation(ReadKind::Count),
                    count(vec![0, 1, 255, 256, u16::MAX])
                )
                    .prop_map(|(variation, count)| ReadHeader::LimitedCount16 { variation, count }),
            ]
        }

        fn read_op() -> impl Strategy<Value = ReadOp> {
            prop_oneof![
                4 => read_header().prop_map(ReadOp::Header),
                1 => (count(vec![0, 254, 255]), any::<u8>())
                    .prop_map(|(variation, set)| ReadOp::DeviceAttribute(variation, set)),
                1 => any::<[bool; 4]>().prop_map(|[class0, class1, class2, class3]| {
                    ReadOp::Classes(Classes::new(class0, EventClasses::new(class1, class2, class3)))
                }),
            ]
        }

        #[derive(Clone, Debug)]
        enum Item {
            Read(ReadHeader),
            Classes(Classes),
            /// the time and interval of a g50v2
            Freeze(u64, u32),
        }

        fn item() -> impl Strategy<Value = Item> {
            prop_oneof![
                read_header().prop_map(Item::Read),
                any::<[bool; 4]>().prop_map(|[class0, class1, class2, class3]| {
                    Item::Classes(Classes::new(
                        class0,
                        EventClasses::new(class1, class2, class3),
                    ))
                }),
                (
                    prop_oneof![Just(0), 0..=Timestamp::MAX_VALUE],
                    prop_oneof![Just(0), any::<u32>()],
                )
                    .prop_map(|(time, interval)| Item::Freeze(time, interval)),
            ]
        }

        fn add(request: Request, item: &Item) -> Request {
            match *item {
                Item::Read(ReadHeader::Range8 {
                    variation,
                    start,
                    stop,
                }) => request.add_one_byte_range(variation, start, stop),
                Item::Read(ReadHeader::Range16 {
                    variation,
                    start,
                    stop,
                }) => request.add_two_byte_range(variation, start, stop),
                Item::Read(ReadHeader::AllObjects { variation }) => {
                    request.add_all_objects(variation)
                }
                Item::Read(ReadHeader::LimitedCount8 { variation, count }) => {
                    request.add_one_byte_limited_count(variation, count)
                }
                Item::Read(ReadHeader::LimitedCount16 { variation, count }) => {
                    request.add_two_byte_limited_count(variation, count)
                }
                Item::Classes(classes) => request.add_classes(classes),
                Item::Freeze(time, interval) => {
                    request.add_time_and_interval(Timestamp::new(time), interval)
                }
            }
        }

        /// a g50v2 with a count of one: the 48-bit time, then the 32-bit interval
        fn freeze_bytes(time: u64, interval: u32) -> Vec<u8> {
            [
                &[50, 2, 0x07, 1][..],
                &time.to_le_bytes()[..6],
                &interval.to_le_bytes(),
            ]
            .concat()
        }

        /// found by `read_requests_parse_to_the_headers_written`: variation 0 names no device
        /// attribute, so the read fails before anything is written
        #[test]
        fn device_attribute_read_of_variation_0_leaves_the_cursor_untouched() {
            let mut buffer = [0; 16];
            let mut cursor = WriteCursor::new(&mut buffer);
            assert_eq!(
                ReadRequest::new()
                    .add_device_attribute(0u8, AttrSet::Private(7))
                    .format(&mut HeaderWriter::new(&mut cursor)),
                Err(BadEncoding::UndefinedVariation(Variation::Group0(0)).into())
            );
            assert_eq!(cursor.written(), [0u8; 0]);
        }

        proptest! {
            #![proptest_config(crate::util::test_support::proptest_config(512))]

            /// A READ request is written as its headers, and the outstation parses each header
            /// back to what was written, alone or together, unless a READ doesn't accept the
            /// variation with that qualifier. A request with a header for g0v0 in any position,
            /// which names no object, fails and writes nothing
            #[test]
            fn read_requests_parse_to_the_headers_written(
                ops in prop::collection::vec(read_op(), 0..7)
            ) {
                let request = build_request(&ops);
                let mut buffer = [0; 256];
                let mut cursor = WriteCursor::new(&mut buffer);
                let result = request.format(&mut HeaderWriter::new(&mut cursor));
                let model = model_request(&ops);
                if model.iter().any(|(group_var, _)| *group_var == (0, 0)) {
                    prop_assert_eq!(
                        result,
                        Err(BadEncoding::UndefinedVariation(Variation::Group0(0)).into())
                    );
                    prop_assert_eq!(cursor.written(), &[0u8; 0]);
                    return Ok(());
                }
                prop_assert_eq!(result, Ok(()));
                let written = cursor.written();
                prop_assert_eq!(written, model.iter().flat_map(model_bytes).collect::<Vec<u8>>());

                for header in &model {
                    prop_assert_eq!(
                        parse_read(&model_bytes(header)),
                        expected(header).map(|header| vec![header])
                    );
                }
                let expected: Result<Vec<ModelHeader>, ObjectParseError> =
                    model.iter().map(expected).collect();
                prop_assert_eq!(parse_read(written), expected);
            }

            /// A `Request` is written as the READ-style headers, class headers and g50v2 freeze
            /// times it holds, in order, and each g50v2 parses back to its time and interval.
            /// Headers with a READ of g0v0 in any position fail and write nothing. Attribute
            /// headers aren't generated: `app/attr.rs` tests their values, and
            /// `attribute_with_a_variation_that_cannot_carry_a_value_leaves_the_cursor_untouched`
            /// the header
            #[test]
            fn headers_are_written_in_order(items in prop::collection::vec(item(), 0..6)) {
                let request = items.iter().fold(Request::new(), add);
                let mut buffer = [0; 256];
                let mut cursor = WriteCursor::new(&mut buffer);
                let result = request.write(&mut HeaderWriter::new(&mut cursor));
                let g0v0 = Variation::Group0(0);
                if items
                    .iter()
                    .any(|item| matches!(item, Item::Read(header) if header.variation() == g0v0))
                {
                    prop_assert_eq!(
                        result,
                        Err(BadEncoding::UndefinedVariation(g0v0).into())
                    );
                    prop_assert_eq!(cursor.written(), &[0u8; 0]);
                    return Ok(());
                }
                prop_assert_eq!(result, Ok(()));
                let expected: Vec<u8> = items
                    .iter()
                    .flat_map(|item| match *item {
                        Item::Read(header) => model_bytes(&model_header(header)),
                        Item::Classes(classes) => model_op(ReadOp::Classes(classes))
                            .iter()
                            .flat_map(model_bytes)
                            .collect(),
                        Item::Freeze(time, interval) => freeze_bytes(time, interval),
                    })
                    .collect();
                prop_assert_eq!(cursor.written(), expected);

                for item in &items {
                    let Item::Freeze(time, interval) = *item else {
                        continue;
                    };
                    let bytes = freeze_bytes(time, interval);
                    let parsed = HeaderCollection::parse(
                        ParseOptions::default(),
                        FunctionCode::FreezeAtTime,
                        &bytes,
                    )
                    .unwrap()
                    .get_only_header()
                    .unwrap();
                    let ObjectHeader::Count(Width::One, 1, CountVariation::Group50Var2(objects)) =
                        parsed
                    else {
                        return Err(TestCaseError::fail(format!("{parsed:?}")));
                    };
                    prop_assert_eq!(
                        objects.single(),
                        Some(Group50Var2 {
                            time: Timestamp::new(time),
                            interval
                        })
                    );
                }
            }
        }
    }
}
