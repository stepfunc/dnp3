// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The message for each request an association handle makes, shared by its async methods and the
//! bindings' bridge, which differ only in how the result comes back

use std::time::Duration;

use crate::app::{FunctionCode, Permissions};
use crate::link::EndpointAddress;
use crate::master::error::{CommandError, TaskError, TimeSyncError};
use crate::master::messages::{AssociationMsg, AssociationMsgType, Message};
use crate::master::promise::Promise;
use crate::master::request::{CommandHeaders, CommandMode, ReadRequest, TimeSyncProcedure};
use crate::master::tasks::command::CommandTask;
use crate::master::tasks::command_no_ack::CommandNoAckTask;
use crate::master::tasks::deadbands::DeadBandsRequest;
use crate::master::tasks::empty_response::EmptyResponseRequest;
use crate::master::tasks::file::authenticate::AuthFileRequest;
use crate::master::tasks::file::close::CloseFileRequest;
use crate::master::tasks::file::directory::DirectoryReader;
use crate::master::tasks::file::get_info::GetFileInfoRequest;
use crate::master::tasks::file::open::OpenFileRequest;
use crate::master::tasks::file::read::{FileReadTask, FileReaderType};
use crate::master::tasks::file::write_block::WriteBlockRequest;
use crate::master::tasks::read::SingleReadTask;
use crate::master::tasks::restart::RestartType;
use crate::master::tasks::time::PendingTimeSync;
use crate::master::tasks::{OneShot, QueuedTask, Task};
use crate::master::{
    AuthKey, BlockNumber, DeadBandHeader, DirReadConfig, FileCredentials, FileError, FileHandle,
    FileInfo, FileMode, FileReadConfig, FileReader, OpenFile, ReadHandler, Request,
};

/// The message that queues `task` on the association with `address`
pub(crate) fn message(address: EndpointAddress, task: impl Into<QueuedTask>) -> Message {
    Message::Association(AssociationMsg {
        address,
        details: AssociationMsgType::QueueTask(task.into()),
    })
}

pub(crate) fn read(request: ReadRequest, promise: Promise<Result<(), TaskError>>) -> Task {
    SingleReadTask::new(request, promise).into()
}

pub(crate) fn read_with_handler(
    request: ReadRequest,
    handler: Box<dyn ReadHandler>,
    promise: Promise<Result<(), TaskError>>,
) -> Task {
    SingleReadTask::new_with_custom_handler(request, handler, promise).into()
}

pub(crate) fn empty_response(
    function: FunctionCode,
    request: Request,
    promise: Promise<Result<(), TaskError>>,
) -> Task {
    OneShot::new(EmptyResponseRequest::new(function, request), promise).into()
}

pub(crate) fn operate(
    mode: CommandMode,
    headers: CommandHeaders,
    promise: Promise<Result<(), CommandError>>,
) -> Task {
    CommandTask::from_mode(mode, headers, promise).into()
}

pub(crate) fn operate_no_ack(
    headers: CommandHeaders,
    promise: Promise<Result<(), TaskError>>,
) -> Task {
    CommandNoAckTask::new(headers, promise).into()
}

pub(crate) fn restart(
    restart_type: RestartType,
    promise: Promise<Result<Duration, TaskError>>,
) -> Task {
    OneShot::new(restart_type, promise).into()
}

pub(crate) fn synchronize_time(
    procedure: TimeSyncProcedure,
    promise: Promise<Result<(), TimeSyncError>>,
) -> QueuedTask {
    PendingTimeSync::user(procedure, promise).into()
}

pub(crate) fn write_dead_bands(
    headers: Vec<DeadBandHeader>,
    promise: Promise<Result<(), TaskError>>,
) -> Task {
    OneShot::new(DeadBandsRequest::new(headers), promise).into()
}

pub(crate) fn check_link_status(promise: Promise<Result<(), TaskError>>) -> Task {
    Task::LinkStatus(promise)
}

pub(crate) fn get_file_auth_key(
    credentials: FileCredentials,
    promise: Promise<Result<AuthKey, FileError>>,
) -> Task {
    OneShot::new(AuthFileRequest { credentials }, promise).into()
}

/// The parameters of a file to open
pub(crate) struct OpenFileParams {
    pub(crate) file_name: String,
    pub(crate) auth_key: AuthKey,
    pub(crate) permissions: Permissions,
    pub(crate) file_size: u32,
    pub(crate) file_mode: FileMode,
    pub(crate) max_block_size: u16,
}

pub(crate) fn open_file(
    params: OpenFileParams,
    promise: Promise<Result<OpenFile, FileError>>,
) -> Task {
    let request = OpenFileRequest {
        file_name: params.file_name,
        auth_key: params.auth_key,
        file_size: params.file_size,
        file_mode: params.file_mode,
        permissions: params.permissions,
        max_block_size: params.max_block_size,
    };
    OneShot::new(request, promise).into()
}

pub(crate) fn write_file_block(
    handle: FileHandle,
    block_number: BlockNumber,
    block_data: Vec<u8>,
    promise: Promise<Result<(), FileError>>,
) -> Task {
    let request = WriteBlockRequest {
        handle,
        block_number,
        block_data,
    };
    OneShot::new(request, promise).into()
}

pub(crate) fn close_file(handle: FileHandle, promise: Promise<Result<(), FileError>>) -> Task {
    OneShot::new(CloseFileRequest { handle }, promise).into()
}

pub(crate) fn get_file_info(
    file_path: String,
    promise: Promise<Result<FileInfo, FileError>>,
) -> Task {
    OneShot::new(GetFileInfoRequest::new(file_path), promise).into()
}

pub(crate) fn read_file(
    remote_file_path: String,
    config: FileReadConfig,
    reader: Box<dyn FileReader>,
    credentials: Option<FileCredentials>,
) -> Task {
    FileReadTask::start(
        remote_file_path,
        config,
        FileReaderType::from_reader(reader),
        credentials,
    )
    .into()
}

pub(crate) fn read_directory(
    dir_path: String,
    config: DirReadConfig,
    credentials: Option<FileCredentials>,
    promise: Promise<Result<Vec<FileInfo>, FileError>>,
) -> Task {
    let reader = Box::new(DirectoryReader::new(promise));
    read_file(dir_path, config.into(), reader, credentials)
}
