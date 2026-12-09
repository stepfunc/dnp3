// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::app::parse::free_format::FreeFormatVariation;
use crate::app::parse::parser::{ObjectHeader, Response};
use crate::app::{FileStatus, FunctionCode, Group70Var5};
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::tasks::{NonReadTask, OneShotRequest, OneShotTask};
use crate::master::MasterApplication;
use crate::master::{BlockNumber, FileHandle, TaskType};
use alloc::vec::Vec;

pub(crate) struct WriteBlockRequest {
    pub(crate) handle: FileHandle,
    pub(crate) block_number: BlockNumber,
    pub(crate) block_data: Vec<u8>,
}

impl OneShotRequest for WriteBlockRequest {
    type Output = ();
    type Error = FileErrorDetail;

    fn function(&self) -> FunctionCode {
        FunctionCode::Write
    }

    fn task_type(&self) -> TaskType {
        TaskType::FileWriteBlock
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        let obj = Group70Var5 {
            file_handle: self.handle.into(),
            block_number: self.block_number.wire_value(),
            file_data: &self.block_data,
        };

        Ok(writer.write_free_format(&obj)?)
    }

    fn parse(&self, response: Response<'_>) -> Result<(), FileErrorDetail> {
        let header = response.objects?.get_only_header()?;

        let obj = match header {
            ObjectHeader::FreeFormat(FreeFormatVariation::Group70Var6(obj)) => obj,
            _ => {
                tracing::warn!(
                    "File WRITE response contains unexpected variation: {}",
                    header.variation()
                );
                return Err(TaskErrorDetail::UnexpectedResponseHeaders.into());
            }
        };

        if obj.status_code != FileStatus::Success {
            tracing::warn!(
                "Unable to write file block (status code == {:?})",
                obj.status_code
            );
            return Err(FileErrorDetail::BadStatus(obj.status_code));
        }

        Ok(())
    }

    fn wrap<A: MasterApplication, S: Completions>(task: OneShotTask<Self, S>) -> NonReadTask<A, S> {
        NonReadTask::WriteFileBlock(task)
    }
}
