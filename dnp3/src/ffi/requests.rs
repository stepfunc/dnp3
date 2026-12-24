// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Master requests made without waiting, for the bindings, which can't await
//!
//! Each function queues its request if the channel's queue has room, and otherwise refuses it at
//! once, so the bindings never buffer requests outside that bounded queue. The callback of a queued
//! request is called exactly once: with the result, or with a shutdown error if the request is
//! dropped instead, as when the channel shuts down. The callback of a refused request is dropped
//! uncalled.
//!
//! A request queued through a slot taken just before a Tokio runtime teardown drops the channel's
//! task stays in the queue until every handle to the channel is dropped (tokio-rs/tokio#7714),
//! so its callback runs only when the bindings release the channel.

use std::mem::DropGuard;
use std::time::Duration;

use dnp3_core::master::PollId;
use tokio::sync::mpsc::error::TrySendError;

use crate::app::{FunctionCode, Shutdown};
use crate::link::EndpointAddress;
use crate::master::messages::{Message, RequestMsg};
use crate::master::poll::PollMsg;
use crate::master::promise::Promise;
use crate::master::{
    AuthKey, BlockNumber, CommandHeaders, CommandMode, DeadBandHeader, FileCredentials, FileError,
    FileHandle, FileInfo, FileReadConfig, MasterApplication, OpenFile, OpenFileRequest,
    ReadRequest, Request, TimeSyncProcedure,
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

/// The callback of a request, called once with its result
pub trait Completion<T>: FnOnce(T) + Send + Sync + 'static {}

impl<T, F: FnOnce(T) + Send + Sync + 'static> Completion<T> for F {}

/// A promise that calls `callback` with a shutdown error if it's dropped uncompleted, so it's made
/// only for a request that has a slot
fn promise<R, E: From<Shutdown>, C: Completion<Result<R, E>>>(
    callback: C,
) -> Promise<Result<R, E>> {
    let callback = DropGuard::new(callback, |callback| {
        callback(Err(Shutdown::default().into()));
    });
    Promise::callback(move |result| DropGuard::dismiss(callback)(result))
}

/// Queue the request `build` makes to the association with `address` if the queue has room,
/// building it only then
fn try_request<A: MasterApplication, B: FnOnce() -> RequestMsg<A>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    build: B,
) -> Result<(), Refused> {
    try_send(channel, || Message::Request(address, build()))
}

/// Queue the message `build` makes if the queue has room, building it only then
fn try_send<A: MasterApplication, B: FnOnce() -> Message<A>>(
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

/// See [`AssociationHandle::read`](crate::master::AssociationHandle::read)
pub fn read<A: MasterApplication, C: Completion<Result<(), TaskError>>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    request: ReadRequest,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::Read(request, promise(callback))
    })
}

/// See [`AssociationHandle::read_with`](crate::master::AssociationHandle::read_with)
pub fn read_with_handler<
    A: MasterApplication,
    C: Completion<Result<Box<A::RequestReader>, TaskError>>,
>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    request: ReadRequest,
    reader: A::RequestReader,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::ReadWith(request, Box::new(reader), promise(callback))
    })
}

/// See [`AssociationHandle::send_and_expect_empty_response`](crate::master::AssociationHandle::send_and_expect_empty_response)
pub fn send_and_expect_empty_response<
    A: MasterApplication,
    C: Completion<Result<(), TaskError>>,
>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    function: FunctionCode,
    request: Request,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::ExpectEmptyResponse(function, request, promise(callback))
    })
}

/// See [`AssociationHandle::operate`](crate::master::AssociationHandle::operate)
pub fn operate<A: MasterApplication, C: Completion<Result<(), CommandError>>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    mode: CommandMode,
    headers: CommandHeaders,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::Operate(mode, headers, promise(callback))
    })
}

/// See [`AssociationHandle::operate_no_ack`](crate::master::AssociationHandle::operate_no_ack)
pub fn operate_no_ack<A: MasterApplication, C: Completion<Result<(), TaskError>>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    headers: CommandHeaders,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::OperateNoAck(headers, promise(callback))
    })
}

/// See [`AssociationHandle::cold_restart`](crate::master::AssociationHandle::cold_restart)
pub fn cold_restart<A: MasterApplication, C: Completion<Result<Duration, TaskError>>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::ColdRestart(promise(callback))
    })
}

/// See [`AssociationHandle::warm_restart`](crate::master::AssociationHandle::warm_restart)
pub fn warm_restart<A: MasterApplication, C: Completion<Result<Duration, TaskError>>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::WarmRestart(promise(callback))
    })
}

/// See [`AssociationHandle::synchronize_time`](crate::master::AssociationHandle::synchronize_time)
pub fn synchronize_time<A: MasterApplication, C: Completion<Result<(), TimeSyncError>>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    procedure: TimeSyncProcedure,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::SynchronizeTime(procedure, promise(callback))
    })
}

/// See [`AssociationHandle::write_dead_bands`](crate::master::AssociationHandle::write_dead_bands)
pub fn write_dead_bands<
    A: MasterApplication,
    C: Completion<Result<(), TaskError>>,
    H: FnOnce() -> Vec<DeadBandHeader>,
>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    headers: H,
    callback: C,
) -> Result<(), Refused> {
    // built only once queued, so a refused request leaves the caller's builder as it was
    try_request(channel, address, || {
        RequestMsg::WriteDeadBands(headers(), promise(callback))
    })
}

/// See [`AssociationHandle::check_link_status`](crate::master::AssociationHandle::check_link_status)
pub fn check_link_status<A: MasterApplication, C: Completion<Result<(), TaskError>>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::CheckLinkStatus(promise(callback))
    })
}

/// See [`AssociationHandle::get_file_auth_key`](crate::master::AssociationHandle::get_file_auth_key)
pub fn get_file_auth_key<A: MasterApplication, C: Completion<Result<AuthKey, FileError>>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    credentials: FileCredentials,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::GetFileAuthKey(credentials, promise(callback))
    })
}

/// See [`AssociationHandle::open_file`](crate::master::AssociationHandle::open_file)
pub fn open_file<A: MasterApplication, C: Completion<Result<OpenFile, FileError>>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    request: OpenFileRequest,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::OpenFile(request, promise(callback))
    })
}

/// See [`AssociationHandle::write_file_block`](crate::master::AssociationHandle::write_file_block)
pub fn write_file_block<
    A: MasterApplication,
    C: Completion<Result<(), FileError>>,
    D: FnOnce() -> Vec<u8>,
>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    handle: FileHandle,
    block_number: BlockNumber,
    block_data: D,
    callback: C,
) -> Result<(), Refused> {
    // copied only once queued, so a refused request holds no copy of the block
    try_request(channel, address, || {
        RequestMsg::WriteFileBlock(handle, block_number, block_data(), promise(callback))
    })
}

/// See [`AssociationHandle::close_file`](crate::master::AssociationHandle::close_file)
pub fn close_file<A: MasterApplication, C: Completion<Result<(), FileError>>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    handle: FileHandle,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::CloseFile(handle, promise(callback))
    })
}

/// See [`AssociationHandle::get_file_info`](crate::master::AssociationHandle::get_file_info)
pub fn get_file_info<A: MasterApplication, C: Completion<Result<FileInfo, FileError>>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    file_path: String,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::GetFileInfo(file_path, promise(callback))
    })
}

/// See [`AssociationHandle::read_directory`](crate::master::AssociationHandle::read_directory)
pub fn read_directory<A: MasterApplication, C: Completion<Result<Vec<FileInfo>, FileError>>>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    dir_path: String,
    config: FileReadConfig,
    credentials: Option<FileCredentials>,
    callback: C,
) -> Result<(), Refused> {
    try_request(channel, address, || {
        RequestMsg::ReadDirectory(dir_path, config, credentials, promise(callback))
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

/// See [`PollHandle::demand`](crate::master::PollHandle::demand)
///
/// The poll has the serial `serial` and belongs to the association with `address`. It has no
/// callback: its measurements go to the association, as those of its other runs do.
pub fn demand_poll<A: MasterApplication>(
    channel: &MasterHandle<A>,
    address: EndpointAddress,
    serial: u64,
) -> Result<(), Refused> {
    let id = PollId::from_raw_parts(address, serial);
    try_send(channel, || Message::Poll(PollMsg::Demand(id)))
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::pin::pin;
    use std::sync::{Arc, Mutex};
    use std::task::Poll;

    use dnp3_core::master::Complete;

    use super::*;
    use crate::app::control::Group41Var2;
    use crate::master::tests::harness::link::{endpoint, OUTSTATION};
    use crate::master::tests::harness::{TestApp, TestFileReader};
    use crate::master::{
        CommandBuilder, CommandErrorKind, CommandSupport, FileErrorKind, MasterChannel,
        MasterChannelConfig, MasterConfig, TaskErrorKind, TimeSyncErrorKind,
    };
    use crate::util::test_support::{poll_once, WallClockBound};

    /// The settings of a channel whose queue holds `size` requests
    fn config(size: NonZeroUsize) -> MasterChannelConfig {
        MasterChannelConfig::new(MasterConfig::new(endpoint(1))).request_queue_size(size)
    }

    // catches a file read whose reader is armed to report its drop, or a directory read whose
    // callback is armed, before the request has a slot: refused, the binding would hear of the
    // read again, though it was already told of the refusal
    #[test]
    fn a_read_refused_by_the_queue_tells_no_reader_and_calls_no_callback() {
        let _bound = WallClockBound::new();
        let (channel, _receiver) = MasterChannel::<TestApp>::create(&config(NonZeroUsize::MIN));
        let channel = MasterHandle::Stream(channel);
        let aborted = Arc::new(Mutex::new(Vec::new()));
        let called = Arc::new(Mutex::new(false));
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
            let called = called.clone();
            let callback = move |_| *called.lock().unwrap() = true;
            let config = FileReadConfig::default();
            read_directory(
                &channel,
                endpoint(OUTSTATION),
                "d".to_string(),
                config,
                None,
                callback,
            )
        };
        // takes the queue's only slot
        check_link_status(&channel, endpoint(OUTSTATION), |_| ()).unwrap();

        assert_eq!(read_file(), Err(Refused::QueueFull));
        assert_eq!(read_directory(), Err(Refused::QueueFull));
        channel.shutdown();
        assert_eq!(read_file(), Err(Refused::Shutdown));
        assert_eq!(read_directory(), Err(Refused::Shutdown));
        assert_eq!(*aborted.lock().unwrap(), []);
        assert!(!*called.lock().unwrap());
    }

    // catches a demand that names another poll, or isn't refused by a full queue or a shutdown
    #[test]
    fn a_demanded_poll_is_queued_or_refused_like_a_request() {
        let _bound = WallClockBound::new();
        let (channel, mut receiver) = MasterChannel::<TestApp>::create(&config(NonZeroUsize::MIN));
        let channel = MasterHandle::Stream(channel);
        let demand = || demand_poll(&channel, endpoint(OUTSTATION), 7);

        assert_eq!(demand(), Ok(()));
        assert_eq!(demand(), Err(Refused::QueueFull));
        let Ok(Message::Poll(PollMsg::Demand(id))) = receiver.queue.try_recv() else {
            panic!("no demand was queued");
        };
        assert_eq!(id, PollId::from_raw_parts(endpoint(OUTSTATION), 7));
        channel.shutdown();
        assert_eq!(demand(), Err(Refused::Shutdown));
    }

    // catches a bridge that fails a request with a function code whose response isn't empty
    // before the queue admits it: it would call the callback inline, on the binding's
    // thread, and report success while the queue is full or the channel is shut down
    #[test]
    fn an_empty_response_request_with_another_function_is_admitted_or_refused_like_any() {
        let _bound = WallClockBound::new();
        let (channel, mut receiver) = MasterChannel::<TestApp>::create(&config(NonZeroUsize::MIN));
        let channel = MasterHandle::Stream(channel);
        let results = Arc::new(Mutex::new(Vec::new()));
        let request = || {
            let results = results.clone();
            let callback = move |result: Result<(), TaskError>| {
                results
                    .lock()
                    .unwrap()
                    .push(result.map_err(|err| err.kind()));
            };
            send_and_expect_empty_response(
                &channel,
                endpoint(OUTSTATION),
                FunctionCode::Read,
                Request::new(),
                callback,
            )
        };

        // queued with its callback, which isn't called until the master processes it
        assert_eq!(request(), Ok(()));
        assert_eq!(*results.lock().unwrap(), []);
        assert!(matches!(
            poll_once(pin!(receiver.queue.recv())),
            Poll::Ready(Some(Message::Request(
                _,
                RequestMsg::ExpectEmptyResponse(FunctionCode::Read, ..)
            )))
        ));
        // refused by the full queue, then by the shutdown, without a call
        check_link_status(&channel, endpoint(OUTSTATION), |_| ()).unwrap();
        assert_eq!(request(), Err(Refused::QueueFull));
        channel.shutdown();
        assert_eq!(request(), Err(Refused::Shutdown));
        // the shutdown is from dropping the queued request
        assert_eq!(*results.lock().unwrap(), [Err(TaskErrorKind::Shutdown)]);
    }

    // catches a completion that sets off the guard: the binding would get a shutdown error in place
    // of the result
    #[test]
    fn a_completed_request_calls_its_callback_with_the_result() {
        let results = Arc::new(Mutex::new(Vec::new()));
        let promise = promise({
            let results = results.clone();
            move |result: Result<u8, TaskError>| results.lock().unwrap().push(result.ok())
        });
        promise.complete(Ok(7));
        assert_eq!(*results.lock().unwrap(), [Some(7)]);
    }

    // catches a queued request that drops its callback uncalled, which would leave a binding's
    // caller waiting for good, or that reports another failure than the shutdown
    #[test]
    fn a_dropped_request_calls_its_callback_once_with_the_shutdown_of_its_error_type() {
        let _bound = WallClockBound::new();
        let (channel, receiver) =
            MasterChannel::<TestApp>::create(&config(NonZeroUsize::new(4).unwrap()));
        let channel = MasterHandle::Stream(channel);
        let address = endpoint(OUTSTATION);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let record = |name: &'static str| {
            let calls = calls.clone();
            move |kind: TaskErrorKind| calls.lock().unwrap().push((name, kind))
        };

        let report = record("task");
        cold_restart(&channel, address, move |result| {
            report(result.unwrap_err().kind())
        })
        .unwrap();
        let report = record("command");
        let headers = CommandBuilder::single_header_u8(Group41Var2::new(7), 0);
        operate(
            &channel,
            address,
            CommandMode::DirectOperate,
            headers,
            move |result| match result.unwrap_err().kind() {
                CommandErrorKind::Task(kind) => report(kind),
                other => panic!("{other:?}"),
            },
        )
        .unwrap();
        let report = record("time");
        synchronize_time(
            &channel,
            address,
            TimeSyncProcedure::Lan,
            move |result| match result.unwrap_err().kind() {
                TimeSyncErrorKind::Task(kind) => report(kind),
                other => panic!("{other:?}"),
            },
        )
        .unwrap();
        let report = record("file");
        get_file_info(
            &channel,
            address,
            "f".to_string(),
            move |result| match result.unwrap_err().kind() {
                FileErrorKind::Task(kind) => report(kind),
                other => panic!("{other:?}"),
            },
        )
        .unwrap();

        assert_eq!(*calls.lock().unwrap(), []);
        drop(receiver);
        // in any order
        let mut calls = calls.lock().unwrap();
        calls.sort_by_key(|(name, _)| *name);
        let shutdown = |name| (name, TaskErrorKind::Shutdown);
        assert_eq!(*calls, ["command", "file", "task", "time"].map(shutdown));
    }
}
