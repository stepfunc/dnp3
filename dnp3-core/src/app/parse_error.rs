// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::range::InvalidRange;
use crate::app::sequence::Sequence;
use crate::app::variations::Variation;
use crate::app::{FunctionCode, QualifierCode};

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

/// Whether an [`ObjectParseError`] means the input is invalid or that the parser doesn't support it
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParseErrorCause {
    /// The parser doesn't support what was received, which may be valid
    Unsupported,
    /// What was received is encoded incorrectly
    Invalid,
    /// Either, depending on the case: e.g. a qualifier the specification disallows for a
    /// variation, or one it allows that the parser doesn't support
    UnsupportedOrInvalid,
}

impl ObjectParseError {
    /// Whether the error means the input is invalid or that the parser doesn't support it
    pub(crate) fn cause(&self) -> ParseErrorCause {
        match self {
            ObjectParseError::UnknownGroupVariation(_, _)
            | ObjectParseError::UnsupportedQualifier(_)
            | ObjectParseError::UnsupportedFreeFormatCount(_) => ParseErrorCause::Unsupported,
            ObjectParseError::InvalidQualifierForVariation(_, _) => {
                ParseErrorCause::UnsupportedOrInvalid
            }
            ObjectParseError::InvalidQualifier(_)
            | ObjectParseError::InsufficientBytes
            | ObjectParseError::InvalidRange(_, _)
            | ObjectParseError::ZeroLengthOctetData
            | ObjectParseError::BadAttribute(_)
            | ObjectParseError::BadEncoding => ParseErrorCause::Invalid,
        }
    }
}

impl From<TrailingBytes> for ObjectParseError {
    fn from(_: TrailingBytes) -> Self {
        Self::BadEncoding
    }
}

/// Errors that occur when interpreting a header as a request header
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum RequestValidationError {
    /// Function code not allowed in requests
    #[error("Function {0:?} not allowed in tasks")]
    UnexpectedFunction(FunctionCode),
    /// Request with either FIR or FIN == 0
    #[error("tasks must must have both FIR and FIN set to 1")]
    NonFirFin,
    /// Request with an UNS bit that doesn't match the function code (only allowed in Confirm)
    #[error("UNS bit not allowed for function: {0:?}")]
    UnexpectedUnsBit(FunctionCode),
}

/// Errors that occur when interpreting a header as a response header
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ResponseValidationError {
    /// Function code not allowed in responses
    #[error("function {0:?} not allowed in responses")]
    UnexpectedFunction(FunctionCode),
    /// Solicited response with UNS == 1
    #[error("solicited responses may not have the UNS bit set")]
    SolicitedResponseWithUnsBit,
    /// Unsolicited response without UNS == 0
    #[error("unsolicited responses must have the UNS bit set")]
    UnsolicitedResponseWithoutUnsBit,
    /// Unsolicited response with either FIR or FIN == 0
    #[error("unsolicited responses must have FIR = 1 and FIN = 1")]
    UnsolicitedResponseWithoutFirAndFin,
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

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn classifies_each_error_by_cause() {
        use ParseErrorCause::*;

        let cases = [
            (ObjectParseError::UnknownGroupVariation(111, 5), Unsupported),
            (
                ObjectParseError::InvalidQualifierForVariation(
                    Variation::Group111(5),
                    QualifierCode::Range8,
                ),
                UnsupportedOrInvalid,
            ),
            (ObjectParseError::UnsupportedFreeFormatCount(2), Unsupported),
            (ObjectParseError::UnsupportedQualifier(0x02), Unsupported),
            (ObjectParseError::InvalidQualifier(0xFF), Invalid),
            (ObjectParseError::InsufficientBytes, Invalid),
            (ObjectParseError::InvalidRange(2, 1), Invalid),
            (ObjectParseError::ZeroLengthOctetData, Invalid),
            (
                ObjectParseError::BadAttribute(AttrParseError::ReadError),
                Invalid,
            ),
            (ObjectParseError::BadEncoding, Invalid),
        ];

        for (err, expected) in cases {
            assert_eq!(err.cause(), expected, "{err:?}");
        }
    }
}
