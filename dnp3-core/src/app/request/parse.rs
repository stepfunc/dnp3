// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What an outstation does to a parsed fragment to use it as a request

use xxhash_rust::xxh64::xxh64;

use crate::app::FunctionCode;
use crate::app::header::RequestHeader;
use crate::app::parse::count::CountSequence;
use crate::app::parse::parser::{FragmentKind, HeaderCollection, ParsedFragment};
use crate::app::parse::traits::FixedSize;
use crate::app::parse_error::ObjectParseError;

#[derive(Copy, Clone)]
pub(crate) struct Request<'a> {
    pub(crate) header: RequestHeader,
    pub(crate) objects: Result<HeaderCollection<'a>, ObjectParseError>,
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

impl<'a> ParsedFragment<'a> {
    pub(crate) fn to_request(self) -> Result<Request<'a>, RequestValidationError> {
        let function = match self.kind {
            FragmentKind::Request(function) => function,
            FragmentKind::Response(function, _) => {
                return Err(RequestValidationError::UnexpectedFunction(function.into()));
            }
        };

        if !(self.control.is_fir_and_fin()) {
            return Err(RequestValidationError::NonFirFin);
        }

        if self.control.uns && function != FunctionCode::Confirm {
            return Err(RequestValidationError::UnexpectedUnsBit(function));
        }

        Ok(Request {
            header: RequestHeader {
                control: self.control,
                function,
            },
            objects: self.objects,
        })
    }
}

impl<'a, T: FixedSize> CountSequence<'a, T> {
    /// The encoded values
    pub(crate) fn bytes(&self) -> &'a [u8] {
        self.data
    }
}

impl HeaderCollection<'_> {
    /// The number of bytes the headers take
    pub(crate) fn len(&self) -> usize {
        self.data.len()
    }

    /// The function the headers were parsed for
    pub(crate) fn function(&self) -> FunctionCode {
        self.function
    }

    pub(crate) fn hash(&self) -> u64 {
        xxh64(self.data, 0)
    }
}

impl FunctionCode {
    /// whether a fragment with this function code may carry object headers
    pub(crate) fn objects_allowed(self) -> bool {
        match self {
            FunctionCode::Read
            | FunctionCode::Write
            | FunctionCode::Select
            | FunctionCode::Operate
            | FunctionCode::DirectOperate
            | FunctionCode::DirectOperateNoResponse
            | FunctionCode::ImmediateFreeze
            | FunctionCode::ImmediateFreezeNoResponse
            | FunctionCode::FreezeClear
            | FunctionCode::FreezeClearNoResponse
            | FunctionCode::FreezeAtTime
            | FunctionCode::FreezeAtTimeNoResponse
            | FunctionCode::InitializeApplication
            | FunctionCode::StartApplication
            | FunctionCode::StopApplication
            | FunctionCode::EnableUnsolicited
            | FunctionCode::DisableUnsolicited
            | FunctionCode::AssignClass
            | FunctionCode::OpenFile
            | FunctionCode::CloseFile
            | FunctionCode::DeleteFile
            | FunctionCode::GetFileInfo
            | FunctionCode::AuthenticateFile
            | FunctionCode::AbortFile
            | FunctionCode::Response
            | FunctionCode::UnsolicitedResponse => true,
            FunctionCode::Confirm
            | FunctionCode::ColdRestart
            | FunctionCode::WarmRestart
            | FunctionCode::InitializeData
            | FunctionCode::DelayMeasure
            | FunctionCode::RecordCurrentTime
            | FunctionCode::SaveConfiguration => false,
        }
    }

    /// whether a request with this function code is one the outstation never answers
    pub(crate) fn is_no_response(self) -> bool {
        match self {
            FunctionCode::DirectOperateNoResponse
            | FunctionCode::ImmediateFreezeNoResponse
            | FunctionCode::FreezeClearNoResponse
            | FunctionCode::FreezeAtTimeNoResponse => true,
            FunctionCode::Confirm
            | FunctionCode::Read
            | FunctionCode::Write
            | FunctionCode::Select
            | FunctionCode::Operate
            | FunctionCode::DirectOperate
            | FunctionCode::ImmediateFreeze
            | FunctionCode::FreezeClear
            | FunctionCode::FreezeAtTime
            | FunctionCode::ColdRestart
            | FunctionCode::WarmRestart
            | FunctionCode::InitializeData
            | FunctionCode::InitializeApplication
            | FunctionCode::StartApplication
            | FunctionCode::StopApplication
            | FunctionCode::SaveConfiguration
            | FunctionCode::EnableUnsolicited
            | FunctionCode::DisableUnsolicited
            | FunctionCode::AssignClass
            | FunctionCode::DelayMeasure
            | FunctionCode::RecordCurrentTime
            | FunctionCode::OpenFile
            | FunctionCode::CloseFile
            | FunctionCode::DeleteFile
            | FunctionCode::GetFileInfo
            | FunctionCode::AuthenticateFile
            | FunctionCode::AbortFile
            | FunctionCode::Response
            | FunctionCode::UnsolicitedResponse => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::parse::test_support::{control, parse};

    #[test]
    fn request_validation_checks_the_function_then_fir_fin_then_uns() {
        for (fragment, err) in [
            (
                &[0x40, 0x81, 0x00, 0x00][..],
                RequestValidationError::UnexpectedFunction(FunctionCode::Response),
            ),
            (
                &[0x10, 0x82, 0x00, 0x00],
                RequestValidationError::UnexpectedFunction(FunctionCode::UnsolicitedResponse),
            ),
            (&[0x40, 0x01], RequestValidationError::NonFirFin),
            (&[0x80, 0x01], RequestValidationError::NonFirFin),
            (&[0x00, 0x01], RequestValidationError::NonFirFin),
            (&[0x50, 0x01], RequestValidationError::NonFirFin),
            (&[0x40, 0x00], RequestValidationError::NonFirFin),
            (
                &[0xF0, 0x01],
                RequestValidationError::UnexpectedUnsBit(FunctionCode::Read),
            ),
            (
                &[0xD0, 0x02],
                RequestValidationError::UnexpectedUnsBit(FunctionCode::Write),
            ),
        ] {
            assert_eq!(parse(fragment).to_request().err(), Some(err));
        }

        let request = parse(&[0xE7, 0x01]).to_request().unwrap();
        assert_eq!(request.header.control, control(true, true, true, false, 7));

        // only a CONFIRM may set UNS, to confirm an unsolicited response
        let request = parse(&[0xD0, 0x00]).to_request().unwrap();
        assert_eq!(
            request.header,
            RequestHeader {
                control: control(true, true, false, true, 0),
                function: FunctionCode::Confirm,
            }
        );
    }
}
