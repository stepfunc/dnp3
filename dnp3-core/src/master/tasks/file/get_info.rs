// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::file::*;
use crate::app::format::write::HeaderWriter;
use crate::app::parse::free_format::FreeFormatVariation;
use crate::app::parse::parser::ObjectHeader;
use crate::app::response::parse::Response;
use crate::app::{FileStatus, FunctionCode, Timestamp};
use crate::master::MasterApplication;
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::tasks::file::FileTask;
use crate::master::tasks::{NonReadTask, OneShotRequest, OneShotTask};
use crate::master::{FileInfo, TaskType};
use alloc::string::String;

pub(crate) struct GetFileInfoRequest {
    file_name: String,
}

impl GetFileInfoRequest {
    pub(crate) fn new(file_name: String) -> Self {
        Self { file_name }
    }

    /// The file's descriptor in `response`, or the error status the outstation reports instead
    pub(crate) fn descriptor<'a>(
        response: Response<'a>,
    ) -> Result<Group70Var7<'a>, FileErrorDetail> {
        let header = response.get_only_object_header()?;

        match header {
            ObjectHeader::FreeFormat(FreeFormatVariation::Group70Var7(obj)) => Ok(obj),
            // the outstation answers with a status object only to report an error
            ObjectHeader::FreeFormat(FreeFormatVariation::Group70Var4(obj)) => {
                if obj.status_code == FileStatus::Success {
                    warn!("File GET_FILE_INFO response has a success status instead of file info");
                    return Err(TaskErrorDetail::UnexpectedResponseHeaders.into());
                }
                warn!(
                    "Unable to get file info (status code == {:?}): {:?}",
                    obj.status_code,
                    OptionalText(obj.text)
                );
                Err(FileErrorDetail::BadStatus(obj.status_code))
            }
            _ => {
                warn!(
                    "File GET_FILE_INFO response contains unexpected variation: {}",
                    header.variation()
                );
                Err(TaskErrorDetail::UnexpectedResponseHeaders.into())
            }
        }
    }
}

impl OneShotRequest for GetFileInfoRequest {
    type Output = FileInfo;
    type Error = FileErrorDetail;

    fn function(&self) -> FunctionCode {
        FunctionCode::GetFileInfo
    }

    fn task_type(&self) -> TaskType {
        TaskType::GetFileInfo
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        let obj = Group70Var7 {
            file_type: FileType::Other(0),
            file_size: 0,
            time_of_creation: Timestamp::zero(),
            permissions: Default::default(),
            request_id: 0xCAFE,
            file_name: self.file_name.as_str(),
        };
        Ok(writer.write_free_format(&obj)?)
    }

    fn parse(&self, response: Response<'_>) -> Result<FileInfo, FileErrorDetail> {
        Ok(Self::descriptor(response)?.into())
    }

    fn wrap<A: MasterApplication, S: Completions>(task: OneShotTask<Self, S>) -> NonReadTask<A, S> {
        FileTask::GetInfo(task).into()
    }
}
