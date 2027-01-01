// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::vec::Vec;

use crate::app::FreezeInterval;
use crate::app::attr::{OwnedAttribute, is_reserved_variation};
use crate::app::format::write::HeaderWriter;
use crate::app::variations::*;
use crate::master::error::{BadEncoding, TaskErrorDetail};

use super::classes::Classes;
use super::read::ReadHeader;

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
    /// A non-conformant workaround for outstations that don't support `DELAY_MEASURE`. It ignores
    /// network latency, so the time it sets can be off.
    DirectWriteAbsTime,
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
            Header::TimeAndInterval(x) => {
                let (time, interval) = x.time_and_interval();
                if FreezeInterval::new(time, interval) != *x {
                    return Err(BadEncoding::AliasedFreezeInterval(*x));
                }
                Ok(())
            }
            Header::Attribute(x) if is_reserved_variation(x.variation) => {
                Err(BadEncoding::AttributeVariation(x.variation))
            }
            Header::Attribute(x) => x.value.check_encodable().map_err(BadEncoding::Attribute),
        }
    }
}
