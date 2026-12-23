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

use crate::app::FunctionCode;
use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::master::messages::{MasterMsg, Message, RequestMsg};
use crate::master::promise::Promise;
use crate::master::{
    AuthKey, BlockNumber, CommandHeaders, CommandMode, DeadBandHeader, FileCredentials, FileError,
    FileHandle, FileInfo, FileReadConfig, MasterApplication, OpenFile, ReadRequest, Request,
    TimeSyncProcedure,
};
use crate::master::{CommandError, TaskError, TimeSyncError};

use super::MasterHandle;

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
    channel: &MasterHandle<A>,
    build: B,
) -> Result<(), Refused> {
    channel
        .inner()
        .sender
        .try_send_with(build)
        .map_err(|err| match err {
            TrySendError::Full(()) => Refused::QueueFull,
            TrySendError::Closed(()) => Refused::Shutdown,
        })
}

fn promise<T, C: Completion<T>, M: FnOnce() -> C>(make: M) -> Promise<T> {
    Promise::callback(make())
}

/// Queue the request `build` makes to the association with `address` if the queue has room,
/// building it only then
fn try_request<A: MasterApplication, B: FnOnce() -> RequestMsg<A>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    build: B,
) -> Result<(), Refused> {
    try_queue(channel, || Message::Request(address, build()))
}

/// Set the master's decode level
pub fn set_decode_level<A: MasterApplication>(
    channel: &MasterHandle<A>,
    level: DecodeLevel,
) -> Result<(), Refused> {
    try_queue(channel, || {
        Message::Master(MasterMsg::SetDecodeLevel(level))
    })
}

/// See [`AssociationHandle::read`](crate::master::AssociationHandle::read)
pub fn read<A: MasterApplication, C: Completion<Result<(), TaskError>>, M: FnOnce() -> C>(
    channel: &MasterHandle<A>,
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
    C: Completion<Result<Box<A::RequestReader>, TaskError>>,
    M: FnOnce() -> C,
>(
    channel: &MasterHandle<A>,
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
    channel: &MasterHandle<A>,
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
    channel: &MasterHandle<A>,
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
    channel: &MasterHandle<A>,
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
    channel: &MasterHandle<A>,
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
    channel: &MasterHandle<A>,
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
    channel: &MasterHandle<A>,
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
    channel: &MasterHandle<A>,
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
    channel: &MasterHandle<A>,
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
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    credentials: FileCredentials,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::GetFileAuthKey(credentials, promise(make))
    })
}

/// The request [`open_file`] makes
pub use dnp3_core::master::{OpenFileRequest, OpenMode};

/// See [`AssociationHandle::open_file`](crate::master::AssociationHandle::open_file)
pub fn open_file<
    A: MasterApplication,
    C: Completion<Result<OpenFile, FileError>>,
    M: FnOnce() -> C,
>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    request: OpenFileRequest,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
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
    channel: &MasterHandle<A>,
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
    channel: &MasterHandle<A>,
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
    channel: &MasterHandle<A>,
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
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    dir_path: String,
    config: FileReadConfig,
    credentials: Option<FileCredentials>,
    make: M,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::ReadDirectory(dir_path, config, credentials, promise(make))
    })
}

/// See [`AssociationHandle::read_file`](crate::master::AssociationHandle::read_file)
///
/// The reader is armed to report `aborted` if the request is dropped, but only once the request
/// has a slot, so a refused request never calls it.
pub fn read_file<A: MasterApplication>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    remote_file_path: String,
    config: FileReadConfig,
    reader: A::FileReader,
    credentials: Option<FileCredentials>,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::read_file(remote_file_path, config, credentials, reader)
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::num::NonZeroUsize;
    use std::pin::pin;
    use std::sync::{Arc, Mutex};
    use std::task::Poll;

    use super::*;
    use crate::master::tests::harness::link::{endpoint, OUTSTATION};
    use crate::master::tests::harness::{TestApp, TestFileReader};
    use crate::master::MasterChannel;
    use crate::util::test_support::{poll_once, WallClockBound};

    // catches a file read whose reader is armed to report its drop, or a directory read whose
    // completion is made, before the request has a slot: refused, the binding would hear of the
    // read again, though it was already told of the refusal
    #[test]
    fn a_read_refused_by_the_queue_tells_no_reader_and_makes_no_completion() {
        let _bound = WallClockBound::new();
        let (channel, _receiver) = MasterChannel::<TestApp>::create(NonZeroUsize::MIN);
        let channel = MasterHandle::Stream(channel);
        let aborted = Arc::new(Mutex::new(Vec::new()));
        let made = Cell::new(0_usize);
        let read_file = || {
            let reader = TestFileReader::Tagged('f', aborted.clone());
            let config = FileReadConfig::default();
            read_file(
                &channel,
                endpoint(OUTSTATION),
                "f".to_string(),
                config,
                reader,
                None,
            )
        };
        let read_directory = || {
            let make = || {
                made.update(|count| count.saturating_add(1));
                |_result| {}
            };
            let config = FileReadConfig::default();
            read_directory(
                &channel,
                endpoint(OUTSTATION),
                "d".to_string(),
                config,
                None,
                make,
            )
        };
        // takes the queue's only slot
        set_decode_level(&channel, DecodeLevel::nothing()).unwrap();

        assert_eq!(read_file(), Err(Refused::QueueFull));
        assert_eq!(read_directory(), Err(Refused::QueueFull));
        channel.shutdown();
        assert_eq!(read_file(), Err(Refused::Shutdown));
        assert_eq!(read_directory(), Err(Refused::Shutdown));
        assert_eq!(*aborted.lock().unwrap(), []);
        assert_eq!(made.get(), 0);
    }

    // catches a bridge that fails a request with a function code whose response isn't empty
    // before the queue admits it: it would make and call the completion inline, on the binding's
    // thread, and report success while the queue is full or the channel is shut down
    #[test]
    fn an_empty_response_request_with_another_function_is_admitted_or_refused_like_any() {
        let _bound = WallClockBound::new();
        let (channel, mut receiver) = MasterChannel::<TestApp>::create(NonZeroUsize::MIN);
        let channel = MasterHandle::Stream(channel);
        let made = Arc::new(Mutex::new(Vec::new()));
        let request = || {
            let made = made.clone();
            let make = move || {
                let completed = made.clone();
                made.lock().unwrap().push(None);
                move |result: Result<(), TaskError>| {
                    let mut made = completed.lock().unwrap();
                    if let Some(last) = made.last_mut() {
                        *last = Some(result.map_err(|err| err.kind()));
                    }
                }
            };
            send_and_expect_empty_response(
                &channel,
                endpoint(OUTSTATION),
                FunctionCode::Read,
                Request::new(),
                make,
            )
        };

        // queued with its completion, which isn't called until the master processes it
        assert_eq!(request(), Ok(()));
        assert_eq!(*made.lock().unwrap(), [None]);
        assert!(matches!(
            poll_once(pin!(receiver.queue.recv())),
            Poll::Ready(Some(Message::Request(
                _,
                RequestMsg::ExpectEmptyResponse(FunctionCode::Read, ..)
            )))
        ));
        // refused by the full queue, then by the shutdown, without a completion
        set_decode_level(&channel, DecodeLevel::nothing()).unwrap();
        assert_eq!(request(), Err(Refused::QueueFull));
        channel.shutdown();
        assert_eq!(request(), Err(Refused::Shutdown));
        assert_eq!(made.lock().unwrap().len(), 1);
    }
}
