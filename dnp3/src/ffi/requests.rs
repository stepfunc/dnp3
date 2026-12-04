// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Master requests made without waiting, for the bindings, which can't await
//!
//! Each function queues its request if the channel's queue has room, and otherwise refuses it at
//! once, so the bindings never buffer requests outside that bounded queue. A request takes a
//! function that makes its completion, called only once the request has a slot, so a refused
//! request never builds one. The completion is called once with the result, or dropped uncalled
//! if the request is dropped instead, as when the channel shuts down.
//!
//! A request queued through a slot taken just before a Tokio runtime teardown drops the channel's
//! task stays in the queue until every handle to the channel is dropped (tokio-rs/tokio#7714),
//! so its completion is dropped only when the bindings release the channel.

use std::time::Duration;

use tokio::sync::mpsc::error::TrySendError;

use crate::app::{FunctionCode, Permissions};
use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::master::build_task;
use crate::master::error::{CommandError, TaskError, TimeSyncError};
use crate::master::messages::{MasterMsg, Message};
use crate::master::promise::Promise;
use crate::master::tasks::restart::RestartType;
use crate::master::{
    AuthKey, BlockNumber, CommandHeaders, CommandMode, DeadBandHeader, DirReadConfig,
    FileCredentials, FileError, FileHandle, FileInfo, FileMode, FileReadConfig, MasterApplication,
    OpenFile, ReadRequest, Request, TimeSyncProcedure,
};

use super::Requests;

/// Why a request was refused before it was queued
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The channel's request queue is full
    QueueFull,
    /// The channel was shut down, or its task has ended
    Shutdown,
}

/// The completion of a request, called once with its result
pub trait Completion<T>: FnOnce(T) + Send + Sync + 'static {}

impl<T, F: FnOnce(T) + Send + Sync + 'static> Completion<T> for F {}

/// Queue the message `build` makes if the queue has room, building it only then
fn try_queue<A: MasterApplication>(
    channel: &Requests<A>,
    build: impl FnOnce() -> Message<A>,
) -> Result<(), Refused> {
    channel
        .0
        .sender
        .try_send_with(build)
        .map_err(|err| match err {
            TrySendError::Full(()) => Refused::QueueFull,
            TrySendError::Closed(()) => Refused::Shutdown,
        })
}

fn promise<T: Send + 'static, C: Completion<T>>(make: impl FnOnce() -> C) -> Promise<T> {
    Promise::callback(make())
}

/// Set the master's decode level
pub fn set_decode_level<A: MasterApplication>(
    channel: &Requests<A>,
    level: DecodeLevel,
) -> Result<(), Refused> {
    try_queue(channel, || {
        Message::Master(MasterMsg::SetDecodeLevel(level))
    })
}

/// See [`AssociationHandle::read`](crate::master::AssociationHandle::read)
pub fn read<A: MasterApplication, C: Completion<Result<(), TaskError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    request: ReadRequest,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    try_queue(channel, || {
        build_task::message(address, build_task::read(request, promise(make)))
    })
}

/// See [`AssociationHandle::read_with`](crate::master::AssociationHandle::read_with)
pub fn read_with_handler<A: MasterApplication, C: Completion<Result<(), TaskError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    request: ReadRequest,
    reader: A::RequestReader,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    try_queue(channel, || {
        let task = build_task::read_with_handler(request, reader, promise(make));
        build_task::message(address, task)
    })
}

/// See [`AssociationHandle::send_and_expect_empty_response`](crate::master::AssociationHandle::send_and_expect_empty_response)
pub fn send_and_expect_empty_response<
    A: MasterApplication,
    C: Completion<Result<(), TaskError>>,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    function: FunctionCode,
    request: Request,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    try_queue(channel, || {
        let task = build_task::empty_response(function, request, promise(make));
        build_task::message(address, task)
    })
}

/// See [`AssociationHandle::operate`](crate::master::AssociationHandle::operate)
pub fn operate<A: MasterApplication, C: Completion<Result<(), CommandError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    mode: CommandMode,
    headers: CommandHeaders,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    try_queue(channel, || {
        build_task::message(address, build_task::operate(mode, headers, promise(make)))
    })
}

/// See [`AssociationHandle::operate_no_ack`](crate::master::AssociationHandle::operate_no_ack)
pub fn operate_no_ack<A: MasterApplication, C: Completion<Result<(), TaskError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    headers: CommandHeaders,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    try_queue(channel, || {
        build_task::message(address, build_task::operate_no_ack(headers, promise(make)))
    })
}

/// See [`AssociationHandle::cold_restart`](crate::master::AssociationHandle::cold_restart)
pub fn cold_restart<A: MasterApplication, C: Completion<Result<Duration, TaskError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    restart(channel, address, RestartType::ColdRestart, make)
}

/// See [`AssociationHandle::warm_restart`](crate::master::AssociationHandle::warm_restart)
pub fn warm_restart<A: MasterApplication, C: Completion<Result<Duration, TaskError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    restart(channel, address, RestartType::WarmRestart, make)
}

fn restart<A: MasterApplication, C: Completion<Result<Duration, TaskError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    restart_type: RestartType,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    try_queue(channel, || {
        build_task::message(address, build_task::restart(restart_type, promise(make)))
    })
}

/// See [`AssociationHandle::synchronize_time`](crate::master::AssociationHandle::synchronize_time)
pub fn synchronize_time<A: MasterApplication, C: Completion<Result<(), TimeSyncError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    procedure: TimeSyncProcedure,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    try_queue(channel, || {
        let task = build_task::synchronize_time(procedure, promise(make));
        build_task::message(address, task)
    })
}

/// See [`AssociationHandle::write_dead_bands`](crate::master::AssociationHandle::write_dead_bands)
pub fn write_dead_bands<A: MasterApplication, C: Completion<Result<(), TaskError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    headers: impl FnOnce() -> Vec<DeadBandHeader>,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    // built only once queued, so a refused request leaves the caller's builder as it was
    try_queue(channel, || {
        build_task::message(
            address,
            build_task::write_dead_bands(headers(), promise(make)),
        )
    })
}

/// See [`AssociationHandle::check_link_status`](crate::master::AssociationHandle::check_link_status)
pub fn check_link_status<A: MasterApplication, C: Completion<Result<(), TaskError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    try_queue(channel, || {
        build_task::message(address, build_task::check_link_status(promise(make)))
    })
}

/// See [`AssociationHandle::get_file_auth_key`](crate::master::AssociationHandle::get_file_auth_key)
pub fn get_file_auth_key<A: MasterApplication, C: Completion<Result<AuthKey, FileError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    credentials: FileCredentials,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    try_queue(channel, || {
        let task = build_task::get_file_auth_key(credentials, promise(make));
        build_task::message(address, task)
    })
}

/// The parameters of [`AssociationHandle::open_file`](crate::master::AssociationHandle::open_file)
#[derive(Debug)]
pub struct OpenFileRequest {
    /// Name of the file
    pub file_name: String,
    /// Key from [`get_file_auth_key`], or [`AuthKey::none`]
    pub auth_key: AuthKey,
    /// Permissions of a file the request creates
    pub permissions: Permissions,
    /// Size of a file the request creates
    pub file_size: u32,
    /// How to open the file
    pub file_mode: FileMode,
    /// Largest block size to use
    pub max_block_size: u16,
}

/// See [`AssociationHandle::open_file`](crate::master::AssociationHandle::open_file)
pub fn open_file<A: MasterApplication, C: Completion<Result<OpenFile, FileError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    request: OpenFileRequest,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    try_queue(channel, || {
        let request = crate::master::tasks::file::open::OpenFileRequest {
            file_name: request.file_name,
            auth_key: request.auth_key,
            permissions: request.permissions,
            file_size: request.file_size,
            file_mode: request.file_mode,
            max_block_size: request.max_block_size,
        };
        build_task::message(address, build_task::open_file(request, promise(make)))
    })
}

/// See [`AssociationHandle::write_file_block`](crate::master::AssociationHandle::write_file_block)
pub fn write_file_block<A: MasterApplication, C: Completion<Result<(), FileError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    handle: FileHandle,
    block_number: BlockNumber,
    block_data: impl FnOnce() -> Vec<u8>,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    // copied only once queued, so a refused request holds no copy of the block
    try_queue(channel, || {
        let task = build_task::write_file_block(handle, block_number, block_data(), promise(make));
        build_task::message(address, task)
    })
}

/// See [`AssociationHandle::close_file`](crate::master::AssociationHandle::close_file)
pub fn close_file<A: MasterApplication, C: Completion<Result<(), FileError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    handle: FileHandle,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    try_queue(channel, || {
        build_task::message(address, build_task::close_file(handle, promise(make)))
    })
}

/// See [`AssociationHandle::get_file_info`](crate::master::AssociationHandle::get_file_info)
pub fn get_file_info<A: MasterApplication, C: Completion<Result<FileInfo, FileError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    file_path: String,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    try_queue(channel, || {
        build_task::message(address, build_task::get_file_info(file_path, promise(make)))
    })
}

/// See [`AssociationHandle::read_directory`](crate::master::AssociationHandle::read_directory)
pub fn read_directory<A: MasterApplication, C: Completion<Result<Vec<FileInfo>, FileError>>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    dir_path: String,
    config: DirReadConfig,
    credentials: Option<FileCredentials>,
    make: impl FnOnce() -> C,
) -> Result<(), Refused> {
    try_queue(channel, || {
        let task = build_task::read_directory(dir_path, config, credentials, promise(make));
        build_task::message(address, task)
    })
}

/// See [`AssociationHandle::read_file`](crate::master::AssociationHandle::read_file)
///
/// The task that reports `aborted` when it's dropped is built only once the request has a slot,
/// so a refused request never reports it.
pub fn read_file<A: MasterApplication>(
    channel: &Requests<A>,
    address: EndpointAddress,
    remote_file_path: String,
    config: FileReadConfig,
    reader: A::FileReader,
    credentials: Option<FileCredentials>,
) -> Result<(), Refused> {
    try_queue(channel, || {
        let task = build_task::read_file(remote_file_path, config, reader, credentials);
        build_task::message(address, task)
    })
}
