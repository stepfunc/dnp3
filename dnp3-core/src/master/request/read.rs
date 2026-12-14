// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::vec;
use alloc::vec::Vec;
use core::ops::Deref;

use crate::app::attr::AttrSet;
use crate::app::format::write::HeaderWriter;
use crate::app::variations::*;
use crate::app::Variation::Group0;
use crate::master::error::{BadEncoding, TaskErrorDetail};

use super::classes::Classes;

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
///
/// [`Request`]: super::Request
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
pub(crate) struct PollRequest(ReadInner<Shared<[ReadHeader]>>);

// `Arc` keeps the master `Send`, which `dnp3`'s multi-threaded runtime needs. It exists only on
// targets with atomic pointer operations. Targets without them (`thumbv6m`, `riscv32imc`) are
// single-core and have no threads, so `Rc` does the same job there, and the master is `!Send`.
#[cfg(target_has_atomic = "ptr")]
type Shared<T> = alloc::sync::Arc<T>;
#[cfg(not(target_has_atomic = "ptr"))]
type Shared<T> = alloc::rc::Rc<T>;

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
                _ => ReadInner::Multiple(Shared::from(headers)),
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

/// A header that names objects without carrying values, as in a READ
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum ReadHeader {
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

    pub(super) fn variation(self) -> Variation {
        match self {
            ReadHeader::Range8 { variation, .. }
            | ReadHeader::Range16 { variation, .. }
            | ReadHeader::AllObjects { variation }
            | ReadHeader::LimitedCount8 { variation, .. }
            | ReadHeader::LimitedCount16 { variation, .. } => variation,
        }
    }

    /// The variation must name an object: `Group0(0)` writes g0v0, which names none
    pub(super) fn validate(self) -> Result<(), BadEncoding> {
        let variation = self.variation();
        let (group, var) = variation.to_group_and_var();
        match Variation::lookup(group, var) {
            Some(_) => Ok(()),
            None => Err(BadEncoding::UndefinedVariation(variation)),
        }
    }

    pub(super) fn format(self, writer: &mut HeaderWriter) -> Result<(), scursor::WriteError> {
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
