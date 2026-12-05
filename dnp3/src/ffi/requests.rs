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
use crate::master::error::{CommandError, TaskError, TimeSyncError};
use crate::master::messages::{MasterMsg, Message, RequestMsg};
use crate::master::promise::Promise;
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
fn try_queue<A: MasterApplication, B: FnOnce() -> Message<A>>(
    channel: &Requests<A>,
    build: B,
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

fn promise<T: Send + 'static, C: Completion<T>, M: FnOnce() -> C>(make: M) -> Promise<T> {
    Promise::callback(make())
}

/// Queue the request `build` makes to the association with `address` if the queue has room,
/// building it only then
fn try_request<A: MasterApplication, B: FnOnce() -> RequestMsg<A>>(
    channel: &Requests<A>,
    address: EndpointAddress,
    build: B,
) -> Result<(), Refused> {
    try_queue(channel, || Message::Request(address, build()))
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
pub fn read<A: MasterApplication, C: Completion<Result<(), TaskError>>, M: FnOnce() -> C>(
    channel: &Requests<A>,
    address: EndpointAddress,
    request: ReadRequest,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::Read(request, promise(make))
    })
}

/// See [`AssociationHandle::read_with`](crate::master::AssociationHandle::read_with)
pub fn read_with_handler<
    A: MasterApplication,
    C: Completion<Result<(), TaskError>>,
    M: FnOnce() -> C,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    request: ReadRequest,
    reader: A::RequestReader,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::ReadWith(request, Box::new(reader), promise(make))
    })
}

/// See [`AssociationHandle::send_and_expect_empty_response`](crate::master::AssociationHandle::send_and_expect_empty_response)
pub fn send_and_expect_empty_response<
    A: MasterApplication,
    C: Completion<Result<(), TaskError>>,
    M: FnOnce() -> C,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    function: FunctionCode,
    request: Request,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::ExpectEmptyResponse(function, request, promise(make))
    })
}

/// See [`AssociationHandle::operate`](crate::master::AssociationHandle::operate)
pub fn operate<A: MasterApplication, C: Completion<Result<(), CommandError>>, M: FnOnce() -> C>(
    channel: &Requests<A>,
    address: EndpointAddress,
    mode: CommandMode,
    headers: CommandHeaders,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::Operate(mode, headers, promise(make))
    })
}

/// See [`AssociationHandle::operate_no_ack`](crate::master::AssociationHandle::operate_no_ack)
pub fn operate_no_ack<
    A: MasterApplication,
    C: Completion<Result<(), TaskError>>,
    M: FnOnce() -> C,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    headers: CommandHeaders,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::OperateNoAck(headers, promise(make))
    })
}

/// See [`AssociationHandle::cold_restart`](crate::master::AssociationHandle::cold_restart)
pub fn cold_restart<
    A: MasterApplication,
    C: Completion<Result<Duration, TaskError>>,
    M: FnOnce() -> C,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || RequestMsg::ColdRestart(promise(make)))
}

/// See [`AssociationHandle::warm_restart`](crate::master::AssociationHandle::warm_restart)
pub fn warm_restart<
    A: MasterApplication,
    C: Completion<Result<Duration, TaskError>>,
    M: FnOnce() -> C,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || RequestMsg::WarmRestart(promise(make)))
}

/// See [`AssociationHandle::synchronize_time`](crate::master::AssociationHandle::synchronize_time)
pub fn synchronize_time<
    A: MasterApplication,
    C: Completion<Result<(), TimeSyncError>>,
    M: FnOnce() -> C,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    procedure: TimeSyncProcedure,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::SynchronizeTime(procedure, promise(make))
    })
}

/// See [`AssociationHandle::write_dead_bands`](crate::master::AssociationHandle::write_dead_bands)
pub fn write_dead_bands<
    A: MasterApplication,
    C: Completion<Result<(), TaskError>>,
    H: FnOnce() -> Vec<DeadBandHeader>,
    M: FnOnce() -> C,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    headers: H,
    make: M,
) -> Result<(), Refused> {
    // built only once queued, so a refused request leaves the caller's builder as it was
    try_request(channel, address, || {
        RequestMsg::WriteDeadBands(headers(), promise(make))
    })
}

/// See [`AssociationHandle::check_link_status`](crate::master::AssociationHandle::check_link_status)
pub fn check_link_status<
    A: MasterApplication,
    C: Completion<Result<(), TaskError>>,
    M: FnOnce() -> C,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::CheckLinkStatus(promise(make))
    })
}

/// See [`AssociationHandle::get_file_auth_key`](crate::master::AssociationHandle::get_file_auth_key)
pub fn get_file_auth_key<
    A: MasterApplication,
    C: Completion<Result<AuthKey, FileError>>,
    M: FnOnce() -> C,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    credentials: FileCredentials,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::GetFileAuthKey(credentials, promise(make))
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
pub fn open_file<
    A: MasterApplication,
    C: Completion<Result<OpenFile, FileError>>,
    M: FnOnce() -> C,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    request: OpenFileRequest,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        let request = crate::master::tasks::file::open::OpenFileRequest {
            file_name: request.file_name,
            auth_key: request.auth_key,
            permissions: request.permissions,
            file_size: request.file_size,
            file_mode: request.file_mode,
            max_block_size: request.max_block_size,
        };
        RequestMsg::OpenFile(request, promise(make))
    })
}

/// See [`AssociationHandle::write_file_block`](crate::master::AssociationHandle::write_file_block)
pub fn write_file_block<
    A: MasterApplication,
    C: Completion<Result<(), FileError>>,
    D: FnOnce() -> Vec<u8>,
    M: FnOnce() -> C,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    handle: FileHandle,
    block_number: BlockNumber,
    block_data: D,
    make: M,
) -> Result<(), Refused> {
    // copied only once queued, so a refused request holds no copy of the block
    try_request(channel, address, || {
        RequestMsg::WriteFileBlock(handle, block_number, block_data(), promise(make))
    })
}

/// See [`AssociationHandle::close_file`](crate::master::AssociationHandle::close_file)
pub fn close_file<A: MasterApplication, C: Completion<Result<(), FileError>>, M: FnOnce() -> C>(
    channel: &Requests<A>,
    address: EndpointAddress,
    handle: FileHandle,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::CloseFile(handle, promise(make))
    })
}

/// See [`AssociationHandle::get_file_info`](crate::master::AssociationHandle::get_file_info)
pub fn get_file_info<
    A: MasterApplication,
    C: Completion<Result<FileInfo, FileError>>,
    M: FnOnce() -> C,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    file_path: String,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::GetFileInfo(file_path, promise(make))
    })
}

/// See [`AssociationHandle::read_directory`](crate::master::AssociationHandle::read_directory)
pub fn read_directory<
    A: MasterApplication,
    C: Completion<Result<Vec<FileInfo>, FileError>>,
    M: FnOnce() -> C,
>(
    channel: &Requests<A>,
    address: EndpointAddress,
    dir_path: String,
    config: DirReadConfig,
    credentials: Option<FileCredentials>,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::read_directory(dir_path, config, credentials, promise(make))
    })
}

/// See [`AssociationHandle::read_file`](crate::master::AssociationHandle::read_file)
///
/// The reader is armed to report `aborted` if the request is dropped, but only once the request
/// has a slot, so a refused request never calls it.
pub fn read_file<A: MasterApplication>(
    channel: &Requests<A>,
    address: EndpointAddress,
    remote_file_path: String,
    config: FileReadConfig,
    reader: A::FileReader,
    credentials: Option<FileCredentials>,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::read_file(remote_file_path, config, credentials, Box::new(reader))
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::future::Future;
    use std::num::NonZeroUsize;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;
    use crate::master::{Channel, FileAction, FileReader, NoReader, ReadHandler};
    use crate::util::channel::request_queue;
    use crate::util::test_support::WallClockBound;

    const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);

    /// A file reader that counts the calls it gets
    struct CountingReader(Rc<Cell<usize>>);

    impl CountingReader {
        fn count(&self) {
            self.0.set(self.0.get().saturating_add(1));
        }
    }

    impl FileReader for CountingReader {
        fn opened(&mut self, _size: u32) -> FileAction {
            self.count();
            FileAction::Continue
        }

        fn block_received(
            &mut self,
            _block_num: u32,
            _data: &[u8],
        ) -> impl Future<Output = FileAction> {
            self.count();
            std::future::ready(FileAction::Continue)
        }

        fn aborted(&mut self, _err: FileError) {
            self.count();
        }

        fn completed(&mut self) {
            self.count();
        }
    }

    struct CountingApp;

    impl ReadHandler for CountingApp {}

    impl MasterApplication for CountingApp {
        type RequestReader = NoReader;
        type FileReader = CountingReader;
    }

    // catches a file or directory read armed to report its drop before it has a slot: refused, it
    // would call the reader or the completion, though the binding was already told of the refusal
    #[test]
    fn a_file_read_refused_by_the_queue_calls_neither_its_reader_nor_its_completion() {
        let _bound = WallClockBound::new();
        let (sender, _receiver) = request_queue(NonZeroUsize::MIN);
        let channel: Requests<CountingApp> = Requests(Channel { sender });
        let calls = Rc::new(Cell::new(0));
        // the binding's completion is `Send`, so it can't count into `calls`
        let completions = Arc::new(AtomicUsize::new(0));
        let read_file = || {
            let reader = CountingReader(calls.clone());
            let config = FileReadConfig::default();
            read_file(&channel, OUTSTATION, "f".to_string(), config, reader, None)
        };
        let read_directory = || {
            let completions = completions.clone();
            let make = move || {
                move |_result| {
                    completions.fetch_add(1, Ordering::Relaxed);
                }
            };
            let config = DirReadConfig::default();
            read_directory(&channel, OUTSTATION, "d".to_string(), config, None, make)
        };
        // takes the queue's only slot
        set_decode_level(&channel, DecodeLevel::nothing()).unwrap();

        assert_eq!(read_file(), Err(Refused::QueueFull));
        assert_eq!(read_directory(), Err(Refused::QueueFull));
        channel.shutdown();
        assert_eq!(read_file(), Err(Refused::Shutdown));
        assert_eq!(read_directory(), Err(Refused::Shutdown));
        assert_eq!(calls.get(), 0);
        assert_eq!(completions.load(Ordering::Relaxed), 0);
    }
}
