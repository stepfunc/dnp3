// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::app::parse::free_format::FreeFormatVariation;
use crate::app::parse::parser::ObjectHeader;
use crate::app::response::parse::Response;
use crate::app::{FunctionCode, Group70Var5};
use crate::master::MasterApplication;
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::tasks::file::FileTask;
use crate::master::tasks::file::{check_block, check_transport_status};
use crate::master::tasks::{NonReadTask, OneShotRequest, OneShotTask};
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
        let header = response.get_only_object_header()?;

        let obj = match header {
            ObjectHeader::FreeFormat(FreeFormatVariation::Group70Var6(obj)) => obj,
            _ => {
                warn!(
                    "File WRITE response contains unexpected variation: {}",
                    header.variation()
                );
                return Err(TaskErrorDetail::UnexpectedResponseHeaders.into());
            }
        };

        check_transport_status(self.handle, &obj, "WRITE")?;
        // an outstation may not echo the last bit
        check_block(self.block_number, obj.block_number, "WRITE")?;
        Ok(())
    }

    fn wrap<A: MasterApplication, S: Completions>(task: OneShotTask<Self, S>) -> NonReadTask<A, S> {
        FileTask::WriteBlock(task).into()
    }
}
