// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::mem::DropGuard;
use std::time::Duration;

use crate::app::{FunctionCode, Shutdown};
use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::master::completion::Complete;
use crate::master::error::{
    AssociationError, CommandError, TaskError, TaskErrorKind, TimeSyncError,
};
use crate::master::poll::PollMsg;
use crate::master::promise::Promise;
use crate::master::request::{CommandHeaders, CommandMode, ReadRequest, TimeSyncProcedure};
use crate::master::tasks::file::directory::DirectoryResult;
use crate::master::tasks::file::open::OpenFileRequest;
use crate::master::{
    AssociationConfig, AuthKey, BlockNumber, DeadBandHeader, DirReadConfig, FileCredentials,
    FileError, FileHandle, FileInfo, FileReadConfig, FileReader, MasterApplication, OpenFile,
    Request,
};
use crate::transport::FragmentAddr;
use crate::util::lifecycle::Enabled;

/// Messages sent from the handles to the master task via an mpsc.
pub(crate) enum Message<A: MasterApplication> {
    /// Message to send to the master
    Master(MasterMsg<A>),
    /// A request to the association with this address
    Request(EndpointAddress, RequestMsg<A>),
    /// Add, demand or remove a poll
    Poll(PollMsg),
}

pub(crate) enum MasterMsg<A: MasterApplication> {
    /// enable or disable communication
    EnableCommunication(Enabled),
    /// Add an association to the master
    AddAssociation(
        FragmentAddr,
        AssociationConfig,
        Box<A>,
        Promise<Result<(), AssociationError>>,
    ),
    /// Remove an association from the master
    RemoveAssociation(EndpointAddress),
    /// Set the decoding level
    SetDecodeLevel(DecodeLevel),
    /// Get the decoding level
    GetDecodeLevel(Promise<Result<DecodeLevel, Shutdown>>),
}

/// A request of an association handle, with its arguments and the promise of its result. The
/// master task passes each kind to the core's method for it
pub(crate) enum RequestMsg<A: MasterApplication> {
    Read(ReadRequest, Promise<Result<(), TaskError>>),
    /// boxed, so a large reader doesn't make every message larger
    ReadWith(
        ReadRequest,
        Box<A::RequestReader>,
        Promise<Result<(), TaskError>>,
    ),
    ExpectEmptyResponse(FunctionCode, Request, Promise<Result<(), TaskError>>),
    Operate(
        CommandMode,
        CommandHeaders,
        Promise<Result<(), CommandError>>,
    ),
    OperateNoAck(CommandHeaders, Promise<Result<(), TaskError>>),
    ColdRestart(Promise<Result<Duration, TaskError>>),
    WarmRestart(Promise<Result<Duration, TaskError>>),
    SynchronizeTime(TimeSyncProcedure, Promise<Result<(), TimeSyncError>>),
    WriteDeadBands(Vec<DeadBandHeader>, Promise<Result<(), TaskError>>),
    CheckLinkStatus(Promise<Result<(), TaskError>>),
    GetFileAuthKey(FileCredentials, Promise<Result<AuthKey, FileError>>),
    OpenFile(OpenFileRequest, Promise<Result<OpenFile, FileError>>),
    WriteFileBlock(
        FileHandle,
        BlockNumber,
        Vec<u8>,
        Promise<Result<(), FileError>>,
    ),
    CloseFile(FileHandle, Promise<Result<(), FileError>>),
    GetFileInfo(String, Promise<Result<FileInfo, FileError>>),
    /// a file read, whose reader the message holds armed until the master takes it
    ReadFile(
        String,
        FileReadConfig,
        Option<FileCredentials>,
        Queued<Box<A::FileReader>>,
    ),
    /// a directory read, whose requester the message holds armed until the master takes it
    ReadDirectory(
        String,
        DirReadConfig,
        Option<FileCredentials>,
        Queued<Promise<DirectoryResult>>,
    ),
}

/// What a queued message holds for its requester until the master takes it out with
/// [`DropGuard::dismiss`]. Dropped with the message instead, as when a send is cancelled or the
/// queue is drained at shutdown, it tells the requester that the master shut down
pub(crate) type Queued<T> = DropGuard<T, fn(T)>;

impl<A: MasterApplication> RequestMsg<A> {
    /// A read of the file at `path` into `reader`
    pub(crate) fn read_file(
        path: String,
        config: FileReadConfig,
        credentials: Option<FileCredentials>,
        reader: Box<A::FileReader>,
    ) -> Self {
        let abort: fn(Box<A::FileReader>) = |mut reader| reader.aborted(shutdown());
        Self::ReadFile(path, config, credentials, DropGuard::new(reader, abort))
    }

    /// A read of the listing of the directory at `path`, which reports it to `done`
    pub(crate) fn read_directory(
        path: String,
        config: DirReadConfig,
        credentials: Option<FileCredentials>,
        done: Promise<DirectoryResult>,
    ) -> Self {
        let abort: fn(Promise<DirectoryResult>) = |done| done.complete(Err(shutdown()));
        Self::ReadDirectory(path, config, credentials, DropGuard::new(done, abort))
    }
}

/// What a file read's requester is told when its message is dropped before the master takes it
fn shutdown() -> FileError {
    TaskErrorKind::Shutdown.into()
}
