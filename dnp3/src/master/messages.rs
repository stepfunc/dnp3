// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::master::CommandHeaders;
use crate::master::CommandMode;
use crate::master::ReadRequest;
use crate::master::TimeSyncProcedure;
use std::mem::DropGuard;
use std::time::Duration;

use crate::app::{FunctionCode, Shutdown};
use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::master::poll::PollMsg;
use crate::master::promise::Promise;
use crate::master::{
    AssociationConfig, AuthKey, BlockNumber, DeadBandHeader, FileCredentials, FileError,
    FileHandle, FileInfo, FileReadConfig, FileReader, MasterApplication, OpenFile, Request,
};
use crate::master::{AssociationError, CommandError, TaskError, TimeSyncError};
use dnp3_core::driver::PhysAddr;
use dnp3_core::master::{Complete, EmptyResponseFunction, OpenFileRequest};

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
    /// Add an association to the master
    /// with the outstation's address and where it's reached
    AddAssociation(
        EndpointAddress,
        PhysAddr,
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
        Promise<Result<Box<A::RequestReader>, TaskError>>,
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
    /// a file read, whose reader the message holds armed until the master takes it. Unlike the
    /// promises, which report their own drop, a user's reader isn't told when it's dropped
    ReadFile(
        String,
        FileReadConfig,
        Option<FileCredentials>,
        Queued<Box<A::FileReader>>,
    ),
    ReadDirectory(
        String,
        FileReadConfig,
        Option<FileCredentials>,
        Promise<Result<Vec<FileInfo>, FileError>>,
    ),
}

/// What a queued message holds for a file read's reader until the master takes it out with
/// [`DropGuard::dismiss`]. Dropped with the message instead, as when a send is cancelled or the
/// queue is drained at shutdown, it tells the reader that the master shut down
pub(crate) type Queued<T> = DropGuard<T, fn(T)>;

impl<A: MasterApplication> RequestMsg<A> {
    /// Complete the request to the association with `address` with `err`, the refusal of a master
    /// without a session, unless its function code can't expect an empty response, which fails it
    /// first, as the request it can't encode. A file read's reader is told once. Logged as a
    /// refusal during a session is, and a read as its failure
    pub(crate) fn refuse(self, address: EndpointAddress, err: TaskError) {
        use RequestMsg as R;
        match self {
            R::ExpectEmptyResponse(function, _, done) => {
                if let Err(invalid) = EmptyResponseFunction::try_from(function) {
                    done.complete(Err(invalid));
                    return;
                }
                done.complete(Err(err));
            }
            R::Read(_, done) => {
                tracing::warn!("read failed: {err}");
                done.complete(Err(err));
            }
            R::ReadWith(_, reader, done) => {
                tracing::warn!("read failed: {err}");
                // dropped first, as the core does when a read fails
                drop(reader);
                done.complete(Err(err));
            }
            R::OperateNoAck(_, done) | R::WriteDeadBands(_, done) | R::CheckLinkStatus(done) => {
                done.complete(Err(err))
            }
            R::ColdRestart(done) | R::WarmRestart(done) => done.complete(Err(err)),
            R::Operate(_, _, done) => done.complete(Err(err.into())),
            R::SynchronizeTime(_, done) => done.complete(Err(err.into())),
            R::GetFileAuthKey(_, done) => done.complete(Err(err.into())),
            R::OpenFile(_, done) => done.complete(Err(err.into())),
            R::WriteFileBlock(_, _, _, done) | R::CloseFile(_, done) => {
                done.complete(Err(err.into()))
            }
            R::GetFileInfo(_, done) => done.complete(Err(err.into())),
            R::ReadFile(_, _, _, reader) => DropGuard::dismiss(reader).aborted(err.into()),
            R::ReadDirectory(_, _, _, done) => done.complete(Err(err.into())),
        }
        tracing::debug!("refused a request to {address}: {err}");
    }

    /// A read of the file at `path` into `reader`, boxed, so a large reader doesn't make every
    /// message larger
    pub(crate) fn read_file(
        path: String,
        config: FileReadConfig,
        credentials: Option<FileCredentials>,
        reader: A::FileReader,
    ) -> Self {
        let abort: fn(Box<A::FileReader>) = |mut reader| reader.aborted(Shutdown::default().into());
        let reader = DropGuard::new(Box::new(reader), abort);
        Self::ReadFile(path, config, credentials, reader)
    }
}
