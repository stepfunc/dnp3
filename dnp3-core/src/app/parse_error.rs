// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::QualifierCode;
use crate::app::parse::range::InvalidRange;
use crate::app::sequence::Sequence;
use crate::app::variations::Variation;

use crate::app::attr::AttrParseError;
use scursor::{ReadError, TrailingBytes};

/// Errors that occur when parsing an application layer header
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum HeaderParseError {
    /// Unknown function code
    #[error("unknown function: {1:?}")]
    UnknownFunction(Sequence, u8),
    /// insufficient bytes for a header
    #[error("insufficient bytes for application layer header")]
    InsufficientBytes,
}

/// Errors that occur when parsing object headers
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ObjectParseError {
    /// Unknown group and variation
    #[error("unknown group/variation: g{0}v{1}")]
    UnknownGroupVariation(u8, u8),
    /// Qualifier code that is valid, but that the parser doesn't support
    #[error("unsupported qualifier: 0x{0:02X}")]
    UnsupportedQualifier(u8),
    /// Qualifier code that is reserved
    #[error("invalid qualifier: 0x{0:02X}")]
    InvalidQualifier(u8),
    /// Insufficient bytes for object header or specified object values
    #[error("insufficient bytes for object header or its data")]
    InsufficientBytes,
    /// Range where stop < start
    #[error("invalid range - start: {0} stop: {1}")]
    InvalidRange(u16, u16),
    /// Specified variation and qualifier code are invalid or not supported
    #[error(
        "{:?} may not be used with the qualifier: {} (0x{:02X})",
        .0,
        .1.description(),
        .1.as_u8()
    )]
    InvalidQualifierForVariation(Variation, QualifierCode),
    /// Free format parser can only handle counts of 1
    #[error("Unsupported free-format count: {0}")]
    UnsupportedFreeFormatCount(u8),
    /// Response containing zero-length octet data disallowed by the specification
    #[error("octet-data may not be zero length")]
    ZeroLengthOctetData,
    /// Device attribute parsing error
    #[error(transparent)]
    BadAttribute(#[from] AttrParseError),
    /// Object is not properly encoded
    #[error("Object is not properly encoded")]
    BadEncoding,
}

impl From<TrailingBytes> for ObjectParseError {
    fn from(_: TrailingBytes) -> Self {
        Self::BadEncoding
    }
}

impl From<ReadError> for ObjectParseError {
    fn from(_: ReadError) -> Self {
        ObjectParseError::InsufficientBytes
    }
}

impl From<ReadError> for HeaderParseError {
    fn from(_: ReadError) -> Self {
        HeaderParseError::InsufficientBytes
    }
}

impl From<InvalidRange> for ObjectParseError {
    fn from(r: InvalidRange) -> Self {
        ObjectParseError::InvalidRange(r.start, r.stop)
    }
}
