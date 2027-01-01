// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::FunctionCode;
use crate::app::format::write::HeaderWriter;
use crate::app::response::parse::Response;
use crate::master::MasterApplication;
use crate::master::completion::Completions;
use crate::master::error::{BadEncoding, TaskError, TaskErrorDetail};
use crate::master::tasks::{NonReadTask, OneShotRequest, OneShotTask};
use crate::master::{DeadBandHeader, Request, TaskType};
use alloc::vec::Vec;

/// The function code of a request that expects an empty response, for
/// [`UserRequest::expect_empty_response`](crate::master::UserRequest::expect_empty_response)
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EmptyResponseFunction {
    /// [`FunctionCode::Write`], whose response is empty unless it writes a file's data
    Write,
    /// [`FunctionCode::ImmediateFreeze`]
    ImmediateFreeze,
    /// [`FunctionCode::FreezeClear`]
    FreezeClear,
    /// [`FunctionCode::FreezeAtTime`]
    FreezeAtTime,
    /// [`FunctionCode::InitializeData`], which is obsolete
    InitializeData,
    /// [`FunctionCode::InitializeApplication`]
    InitializeApplication,
    /// [`FunctionCode::StartApplication`]
    StartApplication,
    /// [`FunctionCode::StopApplication`]
    StopApplication,
    /// [`FunctionCode::EnableUnsolicited`]
    EnableUnsolicited,
    /// [`FunctionCode::DisableUnsolicited`]
    DisableUnsolicited,
    /// [`FunctionCode::AssignClass`]
    AssignClass,
    /// [`FunctionCode::RecordCurrentTime`]
    RecordCurrentTime,
}

impl EmptyResponseFunction {
    /// The function code
    pub(crate) fn function(self) -> FunctionCode {
        match self {
            Self::Write => FunctionCode::Write,
            Self::ImmediateFreeze => FunctionCode::ImmediateFreeze,
            Self::FreezeClear => FunctionCode::FreezeClear,
            Self::FreezeAtTime => FunctionCode::FreezeAtTime,
            Self::InitializeData => FunctionCode::InitializeData,
            Self::InitializeApplication => FunctionCode::InitializeApplication,
            Self::StartApplication => FunctionCode::StartApplication,
            Self::StopApplication => FunctionCode::StopApplication,
            Self::EnableUnsolicited => FunctionCode::EnableUnsolicited,
            Self::DisableUnsolicited => FunctionCode::DisableUnsolicited,
            Self::AssignClass => FunctionCode::AssignClass,
            Self::RecordCurrentTime => FunctionCode::RecordCurrentTime,
        }
    }
}

/// Fails with a [`TaskErrorKind::BadEncoding`](crate::master::TaskErrorKind::BadEncoding) error
/// for a function code whose response isn't empty
impl TryFrom<FunctionCode> for EmptyResponseFunction {
    type Error = TaskError;

    fn try_from(function: FunctionCode) -> Result<Self, TaskError> {
        match function {
            FunctionCode::Write => Ok(Self::Write),
            FunctionCode::ImmediateFreeze => Ok(Self::ImmediateFreeze),
            FunctionCode::FreezeClear => Ok(Self::FreezeClear),
            FunctionCode::FreezeAtTime => Ok(Self::FreezeAtTime),
            FunctionCode::InitializeData => Ok(Self::InitializeData),
            FunctionCode::InitializeApplication => Ok(Self::InitializeApplication),
            FunctionCode::StartApplication => Ok(Self::StartApplication),
            FunctionCode::StopApplication => Ok(Self::StopApplication),
            FunctionCode::EnableUnsolicited => Ok(Self::EnableUnsolicited),
            FunctionCode::DisableUnsolicited => Ok(Self::DisableUnsolicited),
            FunctionCode::AssignClass => Ok(Self::AssignClass),
            FunctionCode::RecordCurrentTime => Ok(Self::RecordCurrentTime),
            other => {
                Err(TaskErrorDetail::BadEncoding(BadEncoding::EmptyResponseFunction(other)).into())
            }
        }
    }
}

/// Any request whose response has no object headers
pub(crate) enum EmptyResponseRequest {
    /// A request with one of the functions whose response is empty
    Generic(EmptyResponseFunction, Request),
    /// A WRITE of analog input dead-bands
    DeadBands(Vec<DeadBandHeader>),
}

/// Check that a response has no object headers
pub(crate) fn expect_empty(response: &Response<'_>) -> Result<(), TaskErrorDetail> {
    if response.objects?.is_empty() {
        Ok(())
    } else {
        Err(TaskErrorDetail::UnexpectedResponseHeaders)
    }
}

impl OneShotRequest for EmptyResponseRequest {
    type Output = ();
    type Error = TaskErrorDetail;

    fn function(&self) -> FunctionCode {
        match self {
            Self::Generic(function, _) => function.function(),
            Self::DeadBands(_) => FunctionCode::Write,
        }
    }

    fn task_type(&self) -> TaskType {
        match self {
            Self::Generic(function, _) => TaskType::GenericEmptyResponse(function.function()),
            Self::DeadBands(_) => TaskType::WriteDeadBands,
        }
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        match self {
            Self::Generic(_, request) => request.write(writer),
            Self::DeadBands(headers) => {
                for header in headers {
                    header.write(writer)?;
                }
                Ok(())
            }
        }
    }

    fn parse(&self, response: Response<'_>) -> Result<(), TaskErrorDetail> {
        expect_empty(&response)
    }

    fn wrap<A: MasterApplication, S: Completions>(task: OneShotTask<Self, S>) -> NonReadTask<A, S> {
        NonReadTask::EmptyResponseTask(task)
    }
}

#[cfg(test)]
mod tests {
    use scursor::WriteCursor;

    use super::*;

    #[test]
    fn a_dead_band_write_writes_each_header_with_its_variation_and_index_width() {
        let headers = vec![
            DeadBandHeader::group34_var1_u8(vec![(1, 0x0201), (2, 0x0403)]),
            DeadBandHeader::group34_var1_u16(vec![(0x0102, 0x0605)]),
            DeadBandHeader::group34_var2_u8(vec![(3, 0x0A09_0807)]),
            DeadBandHeader::group34_var2_u16(vec![(0x0304, 0x0E0D_0C0B)]),
            DeadBandHeader::group34_var3_u8(vec![(5, 1.0)]),
            DeadBandHeader::group34_var3_u16(vec![(0x0506, -2.5), (0x0607, 0.0)]),
        ];

        let mut buffer = [0; 128];
        let mut cursor = WriteCursor::new(&mut buffer);
        let request = EmptyResponseRequest::DeadBands(headers);
        request.write(&mut HeaderWriter::new(&mut cursor)).unwrap();

        assert_eq!(
            cursor.written(),
            [
                // g34v1, 1-byte count and prefix: two values
                34, 1, 0x17, 2, 1, 0x01, 0x02, 2, 0x03, 0x04, //
                // g34v1, 2-byte count and prefix
                34, 1, 0x28, 1, 0, 0x02, 0x01, 0x05, 0x06, //
                // g34v2, 1-byte count and prefix
                34, 2, 0x17, 1, 3, 0x07, 0x08, 0x09, 0x0A, //
                // g34v2, 2-byte count and prefix
                34, 2, 0x28, 1, 0, 0x04, 0x03, 0x0B, 0x0C, 0x0D, 0x0E, //
                // g34v3, 1-byte count and prefix: 1.0
                34, 3, 0x17, 1, 5, 0x00, 0x00, 0x80, 0x3F, //
                // g34v3, 2-byte count and prefix: -2.5 and 0.0
                34, 3, 0x28, 2, 0, 0x06, 0x05, 0x00, 0x00, 0x20, 0xC0, 0x07, 0x06, 0x00, 0x00, 0x00,
                0x00,
            ]
        );
    }
}
