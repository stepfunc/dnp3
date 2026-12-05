// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::time::Duration;

use crate::app::{FunctionCode, Shutdown};
use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::master::error::{AssociationError, CommandError, TaskError, TimeSyncError};
use crate::master::poll::PollMsg;
use crate::master::promise::Promise;
use crate::master::request::{CommandHeaders, CommandMode, ReadRequest, TimeSyncProcedure};
use crate::master::tasks::file::directory::DirectoryResult;
use crate::master::tasks::file::open::OpenFileRequest;
use crate::master::tasks::file::read::{FileReadTask, FileReaderType};
use crate::master::{
    AssociationConfig, AuthKey, BlockNumber, DeadBandHeader, DirReadConfig, FileCredentials,
    FileError, FileHandle, FileInfo, MasterApplication, OpenFile, Request,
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
    /// a file read, already holding its reader, so the reader is told if the message is dropped
    /// before it reaches the master
    ReadFile(FileReadTask<A::FileReader, Promise<DirectoryResult>>),
    /// a directory read, already holding the reader that tells its requester, so the requester
    /// is told if the message is dropped before it reaches the master
    ReadDirectory(
        String,
        DirReadConfig,
        Option<FileCredentials>,
        FileReaderType<A::FileReader, Promise<DirectoryResult>>,
    ),
}
