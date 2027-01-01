// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What a master does to a parsed fragment to use it as a response

use crate::app::FunctionCode;
use crate::app::generated::count::CountVariation;
use crate::app::header::{Iin, Iin2, ResponseHeader};
use crate::app::measurement::Time;
use crate::app::parse::parser::{FragmentKind, HeaderCollection, ObjectHeader, ParsedFragment};
use crate::app::parse_error::ObjectParseError;
use crate::app::variations::Variation;

#[derive(Copy, Clone)]
pub(crate) struct Response<'a> {
    pub(crate) header: ResponseHeader,
    pub(crate) raw_objects: &'a [u8],
    pub(crate) objects: Result<HeaderCollection<'a>, ObjectParseError>,
}

impl<'a> Response<'a> {
    pub(crate) fn get_only_object_header(&self) -> Result<ObjectHeader<'a>, SingleHeaderError> {
        self.objects?.get_only_header()
    }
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

impl<'a> ParsedFragment<'a> {
    pub(crate) fn to_response(self) -> Result<Response<'a>, ResponseValidationError> {
        let (function, iin) = match self.kind {
            FragmentKind::Response(function, iin) => (function, iin),
            FragmentKind::Request(function) => {
                return Err(ResponseValidationError::UnexpectedFunction(function));
            }
        };

        if !function.is_unsolicited() && self.control.uns {
            return Err(ResponseValidationError::SolicitedResponseWithUnsBit);
        }

        if function.is_unsolicited() && !self.control.uns {
            return Err(ResponseValidationError::UnsolicitedResponseWithoutUnsBit);
        }

        if function.is_unsolicited() && !self.control.is_fir_and_fin() {
            return Err(ResponseValidationError::UnsolicitedResponseWithoutFirAndFin);
        }

        Ok(Response {
            header: ResponseHeader::new(self.control, function, iin),
            raw_objects: self.raw_objects,
            objects: self.objects,
        })
    }
}

#[derive(Copy, Clone, Debug)]
pub(crate) enum SingleHeaderError {
    BadParse(ObjectParseError),
    NoHeaders,
    MoreThanOneHeader,
}

impl From<ObjectParseError> for SingleHeaderError {
    fn from(err: ObjectParseError) -> Self {
        Self::BadParse(err)
    }
}

impl<'a> HeaderCollection<'a> {
    /// The variation of the first objects whose time is relative to a common time of occurrence
    /// that no header before them gives
    pub(crate) fn relative_time_without_cto(&self) -> Option<Variation> {
        self.iter()
            .take_while(|header| header.cto().is_none())
            .find(ObjectHeader::has_relative_time)
            .map(|header| header.variation())
    }

    pub(crate) fn get_only_header(&self) -> Result<ObjectHeader<'a>, SingleHeaderError> {
        let mut iter = self.iter();
        match iter.next() {
            None => Err(SingleHeaderError::NoHeaders),
            Some(x) => match iter.next() {
                Some(_) => Err(SingleHeaderError::MoreThanOneHeader),
                None => Ok(x),
            },
        }
    }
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

impl Iin {
    /// The IIN2.0, IIN2.1 and IIN2.2 bits, which report a problem with the request
    pub(crate) fn bad_request_errors(self) -> Iin2 {
        let errors = Iin2::NO_FUNC_CODE_SUPPORT | Iin2::OBJECT_UNKNOWN | Iin2::PARAMETER_ERROR;
        Iin2::new(self.iin2.value & errors.value)
    }

    pub(crate) fn has_bad_request_error(self) -> bool {
        self.bad_request_errors().value != 0
    }
}

impl ObjectHeader<'_> {
    pub(crate) fn count(&self) -> Option<&CountVariation<'_>> {
        match self {
            ObjectHeader::Count(_, _, objects) => Some(objects),
            _ => None,
        }
    }

    /// True if the header carries at least one object
    pub(crate) fn has_objects(&self) -> bool {
        match self {
            ObjectHeader::HeaderOnly(..) | ObjectHeader::IndexList(..) => false,
            // a range covers at least one index, and a free-format header holds one object
            ObjectHeader::Range(..) | ObjectHeader::FreeFormat(_) => true,
            ObjectHeader::Count(_, count, _) => *count > 0,
            ObjectHeader::CountAndPrefix8(count, _) => *count > 0,
            ObjectHeader::CountAndPrefix16(count, _) => *count > 0,
        }
    }

    /// True if the header carries objects whose time is relative to a common time of occurrence.
    /// Only prefixed headers can: the variations with relative time (g2v3, g4v3) parse with no
    /// other qualifier that carries objects
    fn has_relative_time(&self) -> bool {
        let has_relative_time = match self {
            ObjectHeader::CountAndPrefix8(_, objects) => objects.has_relative_time(),
            ObjectHeader::CountAndPrefix16(_, objects) => objects.has_relative_time(),
            ObjectHeader::Range(..)
            | ObjectHeader::Count(..)
            | ObjectHeader::FreeFormat(_)
            | ObjectHeader::HeaderOnly(..)
            | ObjectHeader::IndexList(..) => false,
        };
        has_relative_time && self.has_objects()
    }

    /// The time if the header is a common time of occurrence for the headers that follow it
    pub(crate) fn cto(&self) -> Option<Time> {
        match self {
            ObjectHeader::Count(_, 1, CountVariation::Group51Var1(seq)) => {
                seq.single().map(|x| Time::Synchronized(x.time))
            }
            ObjectHeader::Count(_, 1, CountVariation::Group51Var2(seq)) => {
                seq.single().map(|x| Time::Unsynchronized(x.time))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::attr::AttrParseError;
    use crate::app::header::Iin1;
    use crate::app::parse::test_support::{control, parse};

    #[test]
    fn response_validation_checks_the_function_then_uns_then_fir_fin() {
        for (fragment, err) in [
            (
                &[0xD0, 0x01][..],
                ResponseValidationError::UnexpectedFunction(FunctionCode::Read),
            ),
            (
                &[0x00, 0x00],
                ResponseValidationError::UnexpectedFunction(FunctionCode::Confirm),
            ),
            (
                &[0xC0, 0x82, 0x00, 0x00],
                ResponseValidationError::UnsolicitedResponseWithoutUnsBit,
            ),
            (
                &[0x80, 0x82, 0x00, 0x00],
                ResponseValidationError::UnsolicitedResponseWithoutUnsBit,
            ),
            (
                &[0x90, 0x82, 0x00, 0x00],
                ResponseValidationError::UnsolicitedResponseWithoutFirAndFin,
            ),
            (
                &[0x50, 0x82, 0x00, 0x00],
                ResponseValidationError::UnsolicitedResponseWithoutFirAndFin,
            ),
            (
                &[0x10, 0x82, 0x00, 0x00],
                ResponseValidationError::UnsolicitedResponseWithoutFirAndFin,
            ),
            (
                &[0xD0, 0x81, 0x00, 0x00],
                ResponseValidationError::SolicitedResponseWithUnsBit,
            ),
            (
                &[0x50, 0x81, 0x00, 0x00],
                ResponseValidationError::SolicitedResponseWithUnsBit,
            ),
        ] {
            assert_eq!(parse(fragment).to_response().err(), Some(err));
        }

        for (fragment, expected) in [
            (
                &[0xA1, 0x81, 0x12, 0x34],
                control(true, false, true, false, 1),
            ),
            (
                &[0x02, 0x81, 0x12, 0x34],
                control(false, false, false, false, 2),
            ),
            (
                &[0x43, 0x81, 0x12, 0x34],
                control(false, true, false, false, 3),
            ),
            (
                &[0xF4, 0x82, 0x12, 0x34],
                control(true, true, true, true, 4),
            ),
        ] {
            let response = parse(fragment).to_response().unwrap();
            assert_eq!(response.header.control, expected);
            assert_eq!(
                response.header.iin,
                Iin {
                    iin1: Iin1::new(0x12),
                    iin2: Iin2::new(0x34),
                }
            );
        }
    }

    #[test]
    fn classifies_each_error_by_cause() {
        use crate::app::QualifierCode;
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

    #[test]
    fn bad_request_errors_are_iin2_bits_0_to_2() {
        for value in 0..=u8::MAX {
            let iin = Iin::new(Iin1::default(), Iin2::new(value));
            let errors = value & 0b0000_0111;
            assert_eq!(iin.bad_request_errors(), Iin2::new(errors), "{value:#04X}");
            assert_eq!(iin.has_bad_request_error(), errors != 0, "{value:#04X}");
        }
    }
}
