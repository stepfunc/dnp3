// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The message for each request an association handle makes, shared by its async methods and the
//! bindings' bridge, which differ only in how the result comes back

use std::time::Duration;

use crate::app::FunctionCode;
use crate::link::EndpointAddress;
use crate::master::error::{CommandError, TaskError, TimeSyncError};
use crate::master::messages::{AssociationMsg, AssociationMsgType, Message};
use crate::master::promise::{Promise, PromiseFamily};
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
    FileInfo, FileReadConfig, MasterApplication, OpenFile, Request,
};

/// The message that queues `task` on the association with `address`
pub(crate) fn message<A: MasterApplication, T: Into<QueuedTask<A, PromiseFamily>>>(
    address: EndpointAddress,
    task: T,
) -> Message<A> {
    Message::Association(AssociationMsg {
        address,
        details: AssociationMsgType::QueueTask(task.into()),
    })
}

pub(crate) fn read<A: MasterApplication>(
    request: ReadRequest,
    promise: Promise<Result<(), TaskError>>,
) -> Task<A, PromiseFamily> {
    SingleReadTask::new(request, promise).into()
}

pub(crate) fn read_with_handler<A: MasterApplication>(
    request: ReadRequest,
    reader: A::RequestReader,
    promise: Promise<Result<(), TaskError>>,
) -> Task<A, PromiseFamily> {
    SingleReadTask::new_with_custom_handler(request, reader, promise).into()
}

pub(crate) fn empty_response<A: MasterApplication>(
    function: FunctionCode,
    request: Request,
    promise: Promise<Result<(), TaskError>>,
) -> Task<A, PromiseFamily> {
    OneShot::new(EmptyResponseRequest::new(function, request), promise).into()
}

pub(crate) fn operate<A: MasterApplication>(
    mode: CommandMode,
    headers: CommandHeaders,
    promise: Promise<Result<(), CommandError>>,
) -> Task<A, PromiseFamily> {
    CommandTask::from_mode(mode, headers, promise).into()
}

pub(crate) fn operate_no_ack<A: MasterApplication>(
    headers: CommandHeaders,
    promise: Promise<Result<(), TaskError>>,
) -> Task<A, PromiseFamily> {
    CommandNoAckTask::new(headers, promise).into()
}

pub(crate) fn restart<A: MasterApplication>(
    restart_type: RestartType,
    promise: Promise<Result<Duration, TaskError>>,
) -> Task<A, PromiseFamily> {
    OneShot::new(restart_type, promise).into()
}

pub(crate) fn synchronize_time<A: MasterApplication>(
    procedure: TimeSyncProcedure,
    promise: Promise<Result<(), TimeSyncError>>,
) -> QueuedTask<A, PromiseFamily> {
    PendingTimeSync::user(procedure, promise).into()
}

pub(crate) fn write_dead_bands<A: MasterApplication>(
    headers: Vec<DeadBandHeader>,
    promise: Promise<Result<(), TaskError>>,
) -> Task<A, PromiseFamily> {
    OneShot::new(DeadBandsRequest::new(headers), promise).into()
}

pub(crate) fn check_link_status<A: MasterApplication>(
    promise: Promise<Result<(), TaskError>>,
) -> Task<A, PromiseFamily> {
    Task::LinkStatus(Some(promise))
}

pub(crate) fn get_file_auth_key<A: MasterApplication>(
    credentials: FileCredentials,
    promise: Promise<Result<AuthKey, FileError>>,
) -> Task<A, PromiseFamily> {
    OneShot::new(AuthFileRequest { credentials }, promise).into()
}

pub(crate) fn open_file<A: MasterApplication>(
    request: OpenFileRequest,
    promise: Promise<Result<OpenFile, FileError>>,
) -> Task<A, PromiseFamily> {
    OneShot::new(request, promise).into()
}

pub(crate) fn write_file_block<A: MasterApplication>(
    handle: FileHandle,
    block_number: BlockNumber,
    block_data: Vec<u8>,
    promise: Promise<Result<(), FileError>>,
) -> Task<A, PromiseFamily> {
    let request = WriteBlockRequest {
        handle,
        block_number,
        block_data,
    };
    OneShot::new(request, promise).into()
}

pub(crate) fn close_file<A: MasterApplication>(
    handle: FileHandle,
    promise: Promise<Result<(), FileError>>,
) -> Task<A, PromiseFamily> {
    OneShot::new(CloseFileRequest { handle }, promise).into()
}

pub(crate) fn get_file_info<A: MasterApplication>(
    file_path: String,
    promise: Promise<Result<FileInfo, FileError>>,
) -> Task<A, PromiseFamily> {
    OneShot::new(GetFileInfoRequest::new(file_path), promise).into()
}

pub(crate) fn read_file<A: MasterApplication>(
    remote_file_path: String,
    config: FileReadConfig,
    reader: A::FileReader,
    credentials: Option<FileCredentials>,
) -> Task<A, PromiseFamily> {
    FileReadTask::start(
        remote_file_path,
        config,
        FileReaderType::user(reader),
        credentials,
    )
    .into()
}

pub(crate) fn read_directory<A: MasterApplication>(
    dir_path: String,
    config: DirReadConfig,
    credentials: Option<FileCredentials>,
    promise: Promise<Result<Vec<FileInfo>, FileError>>,
) -> Task<A, PromiseFamily> {
    let reader = FileReaderType::directory(DirectoryReader::new(promise));
    FileReadTask::start(dir_path, config.into(), reader, credentials).into()
}
