// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The outcome of every kind of task with a response, as its requester and the
//! application's diagnostics see it, for each way the task can end, and how responses that don't
//! belong to the task are handled while it waits
//!
//! The tables run on the synchronous core harness. How the Tokio driver ends a session, drains
//! the handles' queue at shutdown, and fails a task whose write fails runs on the driver, at the
//! end of the file.

use core::pin::pin;
use core::time::Duration;
use std::io::ErrorKind;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::task::JoinHandle;

use crate::app::attr::{var, AttrSet, BadAttribute, OwnedAttrValue, OwnedAttribute};
use crate::app::control::{Group12Var1, OpType};
use crate::app::{
    ControlField, FileStatus, FileType, FunctionCode, Group70Var2, Group70Var6, Group70Var7, Iin,
    Iin1, Iin2, ObjectParseError, PermissionSet, Permissions, Sequence, Timestamp, Variation,
};
use crate::link::{EndpointAddress, LinkErrorMode};
use crate::master::association::AssociationConfig;
use crate::master::error::{
    AssociationErrorDetail, BadEncoding, CommandResponseError, PollErrorDetail, TaskErrorDetail,
};
use crate::master::messages::RequestMsg;
use crate::master::promise::Promise;
use crate::master::session::core_harness::{
    create_association, create_association_with_time, MasterHarness, Transmission,
};
use crate::master::session::task::MasterTask;
use crate::master::test_fixtures::Slot;
use crate::master::tests::file::{
    file_status_response, file_transport_response, last_block, ReaderEvent, RecordingReader,
};
use crate::master::tests::harness::link::{fragment, master_config, LinkHarness};
use crate::master::tests::harness::requests::{
    analog_event, class_0, class_0_request, disable_unsol_request, empty_response,
    empty_response_custom_iin, free_format_response, integrity_poll_request, response,
    solicited_confirm, unsol_confirm, unsol_with_data, with_con,
};
use crate::master::tests::harness::{
    barrier, AssocInfoEvent, AssocInfoEventQueue, Entry, Gate, Log, ReadEvent, TestApp,
    TestFileReader, TestTime,
};
use crate::master::{
    AssociationHandle, AuthKey, BlockNumber, Classes, CommandBuilder, CommandError, CommandHeaders,
    CommandMode, CommandSupport, DeadBandHeader, DirReadConfig, EventClasses, FileCredentials,
    FileError, FileHandle, FileMode, FileReadConfig, MasterChannel, MasterChannelConfig,
    MasterConfig, OpenFile, ReadRequest, ReadType, Request, TaskError, TaskType, TimeSyncError,
    TimeSyncProcedure,
};
use crate::phys::PhysLayer;
use crate::transport::real::reader::ReceiveConfig;
use crate::util::channel::DEFAULT_QUEUE_SIZE;
use crate::util::end::{EndReason, IoFault};
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::test_support::{named_case, poll_once, watchdog, Sent};

pub(super) const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);
pub(super) const OTHER: EndpointAddress = EndpointAddress::raw(2048);
pub(super) const UNKNOWN: EndpointAddress = EndpointAddress::raw(3000);

const HANDLE: u32 = 0xDEADCAFE;

const REJECTED: Iin = Iin::new(Iin1::new(0x00), Iin2::NO_FUNC_CODE_SUPPORT);

fn crob() -> CommandHeaders {
    CommandBuilder::single_header_u16(Group12Var1::from_op_type(OpType::LatchOn), 3)
}

/// A response that echoes the objects of a request, as a control response does
fn echo(request: &[u8]) -> Vec<u8> {
    let mut response = vec![0xC0 | (request[0] & 0x0F), 0x81, 0x00, 0x00];
    response.extend_from_slice(&request[2..]);
    response
}

/// The request of [`Kind::EmptyResponse`]
fn immediate_freeze() -> Request {
    Request::new().add_all_objects(Variation::Group20Var0)
}

/// The headers of [`Kind::DeadBands`]
fn dead_bands() -> Vec<DeadBandHeader> {
    vec![DeadBandHeader::group34_var1_u8(vec![(1, 100)])]
}

/// The credentials of [`Kind::AuthFile`]
fn credentials() -> FileCredentials {
    FileCredentials {
        user_name: "user".to_string(),
        password: "pass".to_string(),
    }
}

// The arguments of the file requests. Each request has its own path, and none of the arguments is
// a default, so a handle or driver that drops one, or replaces it with a constant, makes another
// request than the core harness does
const OPEN_PATH: &str = "open.txt";
const OPEN_AUTH_KEY: u32 = 0x01020304;
const OPEN_FILE_SIZE: u32 = 0x0A0B0C0D;
const OPEN_MAX_BLOCK_SIZE: u16 = 0x0E0F;
const INFO_PATH: &str = "info.txt";
const DIRECTORY_PATH: &str = "dir";

/// The permissions of [`Kind::OpenFile`]
fn open_permissions() -> Permissions {
    Permissions::same(PermissionSet::all())
}

/// The block of [`Kind::WriteFileBlock`]: the last, block 2
fn final_block() -> BlockNumber {
    let mut block = BlockNumber::default();
    block.increment().unwrap();
    block.increment().unwrap();
    block.set_last();
    block
}

/// The limits of [`Kind::ReadDirectory`]
fn directory_config() -> DirReadConfig {
    DirReadConfig {
        max_block_size: 300,
        max_file_size: 100,
    }
}

/// The kinds of task that wait for a response, as requested through the API
#[derive(Copy, Clone, Debug)]
pub(super) enum Kind {
    Read,
    DirectOperate,
    SelectBeforeOperate,
    ColdRestart,
    EmptyResponse,
    DeadBands,
    TimeSync,
    AuthFile,
    OpenFile,
    CloseFile,
    WriteFileBlock,
    GetFileInfo,
    ReadDirectory,
}

const KINDS: [Kind; 13] = [
    Kind::Read,
    Kind::DirectOperate,
    Kind::SelectBeforeOperate,
    Kind::ColdRestart,
    Kind::EmptyResponse,
    Kind::DeadBands,
    Kind::TimeSync,
    Kind::AuthFile,
    Kind::OpenFile,
    Kind::CloseFile,
    Kind::WriteFileBlock,
    Kind::GetFileInfo,
    Kind::ReadDirectory,
];

/// What the API call returned
#[derive(Debug, PartialEq)]
pub(super) enum Reply {
    Read(Result<(), TaskError>),
    Command(Result<(), CommandError>),
    Restart(Result<Duration, TaskError>),
    Write(Result<(), TaskError>),
    TimeSync(Result<(), TimeSyncError>),
    AuthKey(Result<u32, FileError>),
    Open(Result<OpenFile, FileError>),
    File(Result<(), FileError>),
    /// name and size
    Info(Result<(String, u32), FileError>),
    /// number of entries
    Directory(Result<usize, FileError>),
}

/// The result of a request made of the core harness, as a [`Reply`] once the core completes it
pub(super) struct Pending(Box<dyn Fn() -> Option<Reply>>);

impl Pending {
    fn new<T: 'static>(slot: Slot<T>, reply: fn(T) -> Reply) -> Self {
        Self(Box::new(move || slot.take().map(reply)))
    }

    pub(super) fn take(&self) -> Option<Reply> {
        (self.0)()
    }
}

impl Kind {
    /// Make the request through `association` on the Tokio driver
    fn spawn(self, mut association: AssociationHandle<TestApp>) -> JoinHandle<Reply> {
        tokio::spawn(async move {
            let association = &mut association;
            match self {
                Kind::Read => Reply::Read(association.read(class_0()).await),
                Kind::DirectOperate => Reply::Command(
                    association
                        .operate(CommandMode::DirectOperate, crob())
                        .await,
                ),
                Kind::SelectBeforeOperate => Reply::Command(
                    association
                        .operate(CommandMode::SelectBeforeOperate, crob())
                        .await,
                ),
                Kind::ColdRestart => Reply::Restart(association.cold_restart().await),
                Kind::EmptyResponse => Reply::Write(
                    association
                        .send_and_expect_empty_response(
                            FunctionCode::ImmediateFreeze,
                            immediate_freeze(),
                        )
                        .await,
                ),
                Kind::DeadBands => Reply::Write(association.write_dead_bands(dead_bands()).await),
                Kind::TimeSync => {
                    Reply::TimeSync(association.synchronize_time(TimeSyncProcedure::Lan).await)
                }
                Kind::AuthFile => Reply::AuthKey(
                    association
                        .get_file_auth_key(credentials())
                        .await
                        .map(u32::from),
                ),
                Kind::OpenFile => Reply::Open(
                    association
                        .open_file(
                            OPEN_PATH,
                            AuthKey::new(OPEN_AUTH_KEY),
                            open_permissions(),
                            OPEN_FILE_SIZE,
                            FileMode::Append,
                            OPEN_MAX_BLOCK_SIZE,
                        )
                        .await,
                ),
                Kind::CloseFile => {
                    Reply::File(association.close_file(FileHandle::new(HANDLE)).await)
                }
                Kind::WriteFileBlock => Reply::File(
                    association
                        .write_file_block(FileHandle::new(HANDLE), final_block(), vec![1, 2, 3])
                        .await,
                ),
                Kind::GetFileInfo => Reply::Info(
                    association
                        .get_file_info(INFO_PATH)
                        .await
                        .map(|info| (info.name, info.size)),
                ),
                Kind::ReadDirectory => Reply::Directory(
                    association
                        .read_directory(DIRECTORY_PATH, directory_config(), None)
                        .await
                        .map(|entries| entries.len()),
                ),
            }
        })
    }

    /// Make the same request as [`Self::spawn`] of the core harness's association
    pub(super) fn request(self, harness: &mut MasterHarness) -> Pending {
        match self {
            Kind::Read => Pending::new(harness.read(class_0()), Reply::Read),
            Kind::DirectOperate => Pending::new(
                harness.operate(CommandMode::DirectOperate, crob()),
                Reply::Command,
            ),
            Kind::SelectBeforeOperate => Pending::new(
                harness.operate(CommandMode::SelectBeforeOperate, crob()),
                Reply::Command,
            ),
            Kind::ColdRestart => Pending::new(harness.cold_restart(), Reply::Restart),
            Kind::EmptyResponse => Pending::new(
                harness.send_and_expect_empty_response(
                    FunctionCode::ImmediateFreeze,
                    immediate_freeze(),
                ),
                Reply::Write,
            ),
            Kind::DeadBands => Pending::new(harness.write_dead_bands(dead_bands()), Reply::Write),
            Kind::TimeSync => Pending::new(
                harness.synchronize_time(TimeSyncProcedure::Lan),
                Reply::TimeSync,
            ),
            Kind::AuthFile => Pending::new(harness.get_file_auth_key(credentials()), |result| {
                Reply::AuthKey(result.map(u32::from))
            }),
            Kind::OpenFile => Pending::new(
                harness.open_file(
                    OPEN_PATH,
                    AuthKey::new(OPEN_AUTH_KEY),
                    open_permissions(),
                    OPEN_FILE_SIZE,
                    FileMode::Append,
                    OPEN_MAX_BLOCK_SIZE,
                ),
                Reply::Open,
            ),
            Kind::CloseFile => {
                Pending::new(harness.close_file(FileHandle::new(HANDLE)), Reply::File)
            }
            Kind::WriteFileBlock => Pending::new(
                harness.write_file_block(FileHandle::new(HANDLE), final_block(), vec![1, 2, 3]),
                Reply::File,
            ),
            Kind::GetFileInfo => Pending::new(harness.get_file_info(INFO_PATH), |result| {
                Reply::Info(result.map(|info| (info.name, info.size)))
            }),
            Kind::ReadDirectory => Pending::new(
                harness.read_directory(DIRECTORY_PATH, directory_config(), None),
                |result| Reply::Directory(result.map(|entries| entries.len())),
            ),
        }
    }

    pub(super) fn task_type(self) -> TaskType {
        match self {
            Kind::Read => TaskType::UserRead,
            Kind::DirectOperate | Kind::SelectBeforeOperate => TaskType::Command,
            Kind::ColdRestart => TaskType::Restart,
            Kind::EmptyResponse => TaskType::GenericEmptyResponse(FunctionCode::ImmediateFreeze),
            Kind::DeadBands => TaskType::WriteDeadBands,
            Kind::TimeSync => TaskType::TimeSync,
            Kind::AuthFile => TaskType::FileAuth,
            Kind::OpenFile => TaskType::FileOpen,
            Kind::CloseFile => TaskType::FileClose,
            Kind::WriteFileBlock => TaskType::FileWriteBlock,
            Kind::GetFileInfo => TaskType::GetFileInfo,
            Kind::ReadDirectory => TaskType::FileRead,
        }
    }

    /// The function code of the first request
    pub(super) fn function(self) -> FunctionCode {
        match self {
            Kind::Read => FunctionCode::Read,
            Kind::DirectOperate => FunctionCode::DirectOperate,
            Kind::SelectBeforeOperate => FunctionCode::Select,
            Kind::ColdRestart => FunctionCode::ColdRestart,
            Kind::EmptyResponse => FunctionCode::ImmediateFreeze,
            Kind::DeadBands | Kind::WriteFileBlock => FunctionCode::Write,
            Kind::TimeSync => FunctionCode::RecordCurrentTime,
            Kind::AuthFile => FunctionCode::AuthenticateFile,
            Kind::OpenFile | Kind::ReadDirectory => FunctionCode::OpenFile,
            Kind::CloseFile => FunctionCode::CloseFile,
            Kind::GetFileInfo => FunctionCode::GetFileInfo,
        }
    }

    fn is_read(self) -> bool {
        matches!(self, Kind::Read)
    }

    pub(super) fn ok(self) -> Reply {
        match self {
            Kind::Read => Reply::Read(Ok(())),
            Kind::DirectOperate | Kind::SelectBeforeOperate => Reply::Command(Ok(())),
            Kind::ColdRestart => Reply::Restart(Ok(Duration::from_secs(2))),
            Kind::EmptyResponse | Kind::DeadBands => Reply::Write(Ok(())),
            Kind::TimeSync => Reply::TimeSync(Ok(())),
            Kind::AuthFile => Reply::AuthKey(Ok(42)),
            Kind::OpenFile => Reply::Open(Ok(OpenFile {
                file_handle: FileHandle::new(HANDLE),
                file_size: 8,
                max_block_size: 512,
            })),
            Kind::CloseFile | Kind::WriteFileBlock => Reply::File(Ok(())),
            Kind::GetFileInfo => Reply::Info(Ok(("f.txt".to_string(), 1234))),
            Kind::ReadDirectory => Reply::Directory(Ok(0)),
        }
    }

    pub(super) fn failed(self, err: TaskErrorDetail) -> Reply {
        match self {
            Kind::Read => Reply::Read(Err(err.into())),
            Kind::DirectOperate | Kind::SelectBeforeOperate => Reply::Command(Err(err.into())),
            Kind::ColdRestart => Reply::Restart(Err(err.into())),
            Kind::EmptyResponse | Kind::DeadBands => Reply::Write(Err(err.into())),
            Kind::TimeSync => Reply::TimeSync(Err(err.into())),
            Kind::AuthFile => Reply::AuthKey(Err(err.into())),
            Kind::OpenFile => Reply::Open(Err(err.into())),
            Kind::CloseFile | Kind::WriteFileBlock => Reply::File(Err(err.into())),
            Kind::GetFileInfo => Reply::Info(Err(err.into())),
            Kind::ReadDirectory => Reply::Directory(Err(err.into())),
        }
    }

    fn start_event(self) -> AssocInfoEvent {
        AssocInfoEvent::TaskStart(self.task_type(), self.function(), Sequence::new(0))
    }

    fn success_event(self, last: Sequence) -> AssocInfoEvent {
        AssocInfoEvent::TaskSuccess(self.task_type(), self.function(), last)
    }

    fn failure_event(self, err: TaskErrorDetail) -> AssocInfoEvent {
        AssocInfoEvent::TaskFailure(self.task_type(), err.into())
    }

    /// The successful response to the first request
    pub(super) fn first_response(self, request: &[u8]) -> Vec<u8> {
        match self {
            Kind::Read | Kind::EmptyResponse | Kind::DeadBands | Kind::TimeSync => {
                empty_response(Sequence::new(0))
            }
            Kind::DirectOperate | Kind::SelectBeforeOperate => echo(request),
            Kind::ColdRestart => vec![0xC0, 0x81, 0x00, 0x00, 52, 1, 0x07, 1, 0x02, 0x00],
            Kind::AuthFile => free_format_response(
                Sequence::new(0),
                &Group70Var2 {
                    auth_key: 42,
                    user_name: "",
                    password: "",
                },
            ),
            Kind::OpenFile => file_status_response(0, HANDLE, 8, 512, FileStatus::Success),
            Kind::CloseFile => file_status_response(0, HANDLE, 0, 0, FileStatus::Success),
            Kind::WriteFileBlock => free_format_response(
                Sequence::new(0),
                &Group70Var6 {
                    file_handle: HANDLE,
                    block_number: 0,
                    status_code: FileStatus::Success,
                    text: "",
                },
            ),
            Kind::GetFileInfo => free_format_response(
                Sequence::new(0),
                &Group70Var7 {
                    file_type: FileType::File,
                    file_size: 1234,
                    time_of_creation: Timestamp::new(5678),
                    permissions: Permissions::default(),
                    request_id: 0xCAFE,
                    file_name: "f.txt",
                },
            ),
            Kind::ReadDirectory => file_status_response(0, HANDLE, 0, 512, FileStatus::Success),
        }
    }

    /// True if the response to the first request must have exactly one object header
    fn expects_one_header(self) -> bool {
        match self {
            Kind::ColdRestart
            | Kind::AuthFile
            | Kind::OpenFile
            | Kind::CloseFile
            | Kind::WriteFileBlock
            | Kind::GetFileInfo
            | Kind::ReadDirectory => true,
            Kind::Read
            | Kind::DirectOperate
            | Kind::SelectBeforeOperate
            | Kind::EmptyResponse
            | Kind::DeadBands
            | Kind::TimeSync => false,
        }
    }

    /// Answer the first request, and any requests after it, until the task succeeds, with CON set
    /// in every response if `con`. Returns the sequence number of the last request.
    fn finish(self, harness: &mut MasterHarness, request: &[u8], con: bool) -> Sequence {
        answer(harness, con, self.first_response(request));
        match self {
            Kind::Read
            | Kind::DirectOperate
            | Kind::ColdRestart
            | Kind::EmptyResponse
            | Kind::DeadBands
            | Kind::AuthFile
            | Kind::OpenFile
            | Kind::CloseFile
            | Kind::WriteFileBlock
            | Kind::GetFileInfo => Sequence::new(0),
            Kind::SelectBeforeOperate => {
                let operate = next_request(harness, 1, FunctionCode::Operate);
                answer(harness, con, echo(&operate));
                Sequence::new(1)
            }
            Kind::TimeSync => {
                next_request(harness, 1, FunctionCode::Write);
                answer(harness, con, empty_response(Sequence::new(1)));
                Sequence::new(1)
            }
            Kind::ReadDirectory => {
                next_request(harness, 1, FunctionCode::Read);
                answer(
                    harness,
                    con,
                    file_transport_response(1, HANDLE, last_block(0), &[]),
                );
                next_request(harness, 2, FunctionCode::CloseFile);
                answer(
                    harness,
                    con,
                    file_status_response(2, HANDLE, 0, 0, FileStatus::Success),
                );
                Sequence::new(2)
            }
        }
    }
}

/// Respond, with CON set if `con`, and check that the master confirms a response with CON before it
/// writes anything else
fn answer(harness: &mut MasterHarness, con: bool, response: Vec<u8>) {
    if !con {
        harness.process_response(&response);
        return;
    }
    let seq = ControlField::from(response[0]).seq;
    harness.respond_and_expect(&with_con(response), &solicited_confirm(seq));
}

/// Take the next request, check its sequence and function code, and return it
fn next_request(harness: &mut MasterHarness, seq: u8, function: FunctionCode) -> Vec<u8> {
    let request = match harness.next_transmission() {
        Some(Transmission {
            to: OUTSTATION,
            sent: Sent::Fragment(request),
            ..
        }) => request,
        x => panic!("expected a request to the outstation, but got: {x:?}"),
    };
    assert_eq!(request[..2], [0xC0 | seq, function.as_u8()]);
    request
}

/// A task that has sent its first request
struct Started {
    kind: Kind,
    harness: MasterHarness,
    reply: Pending,
    request: Vec<u8>,
}

fn start(kind: Kind) -> Started {
    let mut harness = create_association_with_time(AssociationConfig::quiet(), TestTime::Fixed);
    let reply = kind.request(&mut harness);
    let request = next_request(&mut harness, 0, kind.function());
    assert_eq!(harness.assoc_events.pop(), [kind.start_event()]);
    Started {
        kind,
        harness,
        reply,
        request,
    }
}

impl Started {
    /// Check that the task ended with this error
    fn expect_failure(&mut self, err: TaskErrorDetail) {
        assert_eq!(self.reply.take(), Some(self.kind.failed(err)));
        assert_eq!(
            self.harness.assoc_events.pop(),
            [self.kind.failure_event(err)]
        );
    }

    /// Check that the task is still waiting for its response, and nothing was written
    fn expect_waiting(&mut self) {
        assert_eq!(self.reply.take(), None);
        self.harness.expect_nothing_sent();
        assert_eq!(self.harness.assoc_events.pop(), []);
    }

    /// Answer the task and check that it succeeds
    fn expect_success(&mut self) {
        self.expect_success_with(false);
    }

    /// Answer the task, with CON set in every response if `con`, and check that it succeeds
    fn expect_success_with(&mut self, con: bool) {
        let kind = self.kind;
        let last = kind.finish(&mut self.harness, &self.request, con);
        assert_eq!(self.reply.take(), Some(kind.ok()));
        assert_eq!(self.harness.assoc_events.pop(), [kind.success_event(last)]);
    }
}

/// Run `test` on a started task of every kind
fn for_every_kind<F: Fn(Started)>(test: F) {
    for kind in KINDS {
        named_case(format!("{kind:?}"), || test(start(kind)));
    }
}

// catches a task that doesn't complete its requester on success, reports itself with the wrong
// type or function, or its success with the wrong sequence, and a response with CON that a task
// doesn't confirm, or confirms after its next request
#[test]
fn every_task_succeeds_confirming_each_response_with_con_before_its_next_request() {
    for con in [false, true] {
        for kind in KINDS {
            named_case(format!("{kind:?} con: {con}"), || {
                start(kind).expect_success_with(con);
            });
        }
    }
}

// catches a response timeout counted from anything but the request, or not enforced
#[test]
fn every_task_times_out_one_response_timeout_after_its_request() {
    for_every_kind(|mut started| {
        started.harness.advance(Duration::from_millis(999));
        started.expect_waiting();
        started.harness.advance(Duration::from_millis(1));
        started.expect_failure(TaskErrorDetail::ResponseTimeout);
    });
}

// catches a response with IIN2 errors that a task accepts, fails with another error, or doesn't
// confirm when it asks for a confirm
#[test]
fn every_task_fails_when_its_response_is_rejected_by_iin2() {
    for con in [false, true] {
        for kind in KINDS {
            named_case(format!("{kind:?} con: {con}"), || {
                let mut started = start(kind);
                let response = empty_response_custom_iin(Sequence::new(0), REJECTED);
                answer(&mut started.harness, con, response);
                started.expect_failure(TaskErrorDetail::RejectedByIin2(REJECTED));
                started.harness.expect_nothing_sent();
            });
        }
    }
}

// catches a first fragment without FIN or CON that a task accepts, or fails with the wrong error:
// a read expects more fragments, other tasks expect one
#[test]
fn every_task_fails_on_a_response_without_fin_or_con() {
    for_every_kind(|mut started| {
        // FIR, but neither FIN nor CON
        started.harness.process_response(&[0x80, 0x81, 0x00, 0x00]);
        let err = if started.kind.is_read() {
            TaskErrorDetail::NonFinWithoutCon
        } else {
            TaskErrorDetail::MultiFragmentResponse
        };
        started.expect_failure(err);
    });
}

// catches a parseable response with the wrong objects that a task accepts, or doesn't confirm when
// it asks for a confirm
#[test]
fn every_task_fails_on_a_response_with_unexpected_objects() {
    for con in [false, true] {
        for kind in KINDS.into_iter().filter(|kind| !kind.is_read()) {
            named_case(format!("{kind:?} con: {con}"), || {
                let mut started = start(kind);
                let expects_objects =
                    !matches!(kind, Kind::EmptyResponse | Kind::DeadBands | Kind::TimeSync);
                let response = if expects_objects {
                    empty_response(Sequence::new(0))
                } else {
                    // a g52v1 time delay
                    vec![0xC0, 0x81, 0x00, 0x00, 52, 1, 0x07, 1, 0x02, 0x00]
                };
                answer(&mut started.harness, con, response);
                let unexpected = TaskErrorDetail::UnexpectedResponseHeaders;
                let reply = match kind {
                    Kind::DirectOperate | Kind::SelectBeforeOperate => {
                        Reply::Command(Err(CommandResponseError::HeaderCountMismatch.into()))
                    }
                    _ => kind.failed(unexpected),
                };
                assert_eq!(started.reply.take(), Some(reply));
                assert_eq!(
                    started.harness.assoc_events.pop(),
                    [kind.failure_event(unexpected)]
                );
                started.harness.expect_nothing_sent();
            });
        }
    }
}

// catches a response with CON that is confirmed although its objects don't parse
#[test]
fn no_task_confirms_a_response_with_con_whose_objects_do_not_parse() {
    for_every_kind(|mut started| {
        // a valid fragment whose object header is cut short after its group
        let response = with_con(vec![0xC0, 0x81, 0x00, 0x00, 0x01]);
        started.harness.process_response(&response);
        started.expect_failure(ObjectParseError::InsufficientBytes.into());
        started.harness.expect_nothing_sent();
    });
}

// catches a task whose response must have one object header that accepts two, here the expected
// header twice, or doesn't confirm the response when it asks for a confirm
#[test]
fn every_single_header_task_fails_on_a_response_with_two_headers() {
    for con in [false, true] {
        for kind in KINDS.into_iter().filter(|kind| kind.expects_one_header()) {
            named_case(format!("{kind:?} con: {con}"), || {
                let mut started = start(kind);
                let mut response = kind.first_response(&started.request);
                let header = response[4..].to_vec();
                response.extend_from_slice(&header);
                answer(&mut started.harness, con, response);

                let err = TaskErrorDetail::UnexpectedResponseHeaders;
                assert_eq!(started.reply.take(), Some(kind.failed(err)));
                assert_eq!(
                    started.harness.assoc_events.pop(),
                    [kind.failure_event(err)]
                );
                started.harness.expect_nothing_sent();
            });
        }
    }
}

/// Fragments that aren't valid responses: one too short for the IIN, and a solicited response with
/// the UNS bit
pub(super) const MALFORMED: [&[u8]; 2] = [&[0xC0, 0x81, 0x00], &[0xD0, 0x81, 0x00, 0x00]];

// catches a malformed fragment from the task's outstation that the task ignores, or fails with
// another error
#[test]
fn every_task_fails_on_a_malformed_fragment_from_its_outstation() {
    for fragment in MALFORMED {
        for kind in KINDS {
            named_case(format!("{kind:?} {fragment:?}"), || {
                let mut started = start(kind);
                started.harness.process_response(fragment);
                started.expect_failure(TaskErrorDetail::Transport);
            });
        }
    }
}

// catches a malformed fragment from another outstation that fails the task
#[test]
fn every_task_ignores_malformed_fragments_from_other_outstations() {
    for_every_kind(|mut started| {
        for fragment in MALFORMED {
            started.harness.process_response_from(OTHER, fragment);
        }
        started.expect_waiting();
        started.expect_success();
    });
}

// catches a malformed fragment from another outstation that restarts the task's response timeout
#[test]
fn malformed_fragments_from_other_outstations_do_not_extend_any_task_deadline() {
    for_every_kind(|mut started| {
        for fragment in MALFORMED {
            started.harness.advance(Duration::from_millis(250));
            started.harness.process_response_from(OTHER, fragment);
        }
        started.harness.advance(Duration::from_millis(499));
        started.expect_waiting();
        started.harness.advance(Duration::from_millis(1));
        started.expect_failure(TaskErrorDetail::ResponseTimeout);
    });
}

// catches a task, or a request queued behind it, that fails with another error than the reason
// the session ends, or isn't failed at all, for each reason the driver ends a session with
#[test]
fn every_task_fails_with_the_reason_its_session_ends() {
    let reset = IoFault::from(ErrorKind::ConnectionReset);
    let reasons = [
        (EndReason::Disabled, TaskErrorDetail::Disabled),
        (EndReason::Shutdown, TaskErrorDetail::Shutdown),
        (EndReason::Io(reset), TaskErrorDetail::Io(reset)),
    ];
    for (reason, err) in reasons {
        for kind in KINDS {
            named_case(format!("{kind:?} {reason:?}"), || {
                let mut started = start(kind);
                let queued = started.harness.read(class_0());

                started.harness.end_session(reason);
                started.expect_failure(err);
                assert_eq!(queued.take(), Some(Err(err.into())));
                started.harness.expect_nothing_sent();
            });
        }
    }
}

// catches an automatic task, the DISABLE_UNSOLICITED that starts up the association or the
// integrity poll after it, that isn't failed with the reason its session ends, or is reported as
// another type
#[test]
fn automatic_tasks_fail_with_the_reason_their_session_ends() {
    let reasons = [
        (EndReason::Disabled, TaskErrorDetail::Disabled),
        (EndReason::Shutdown, TaskErrorDetail::Shutdown),
    ];
    for (reason, err) in reasons {
        for integrity in [false, true] {
            named_case(format!("{reason:?} integrity: {integrity}"), || {
                let config = AssociationConfig {
                    disable_unsol_classes: EventClasses::all(),
                    startup_integrity_classes: Classes::all(),
                    ..AssociationConfig::quiet()
                };
                let mut harness = create_association(config);
                harness.expect_write(&disable_unsol_request(Sequence::new(0)));
                let disable_unsol = AssocInfoEvent::TaskStart(
                    TaskType::DisableUnsolicited,
                    FunctionCode::DisableUnsolicited,
                    Sequence::new(0),
                );
                let task_type = if integrity {
                    harness.process_response(&empty_response(Sequence::new(0)));
                    harness.expect_write(&integrity_poll_request(Sequence::new(1)));
                    assert_eq!(
                        harness.assoc_events.pop(),
                        [
                            disable_unsol,
                            AssocInfoEvent::TaskSuccess(
                                TaskType::DisableUnsolicited,
                                FunctionCode::DisableUnsolicited,
                                Sequence::new(0),
                            ),
                            AssocInfoEvent::TaskStart(
                                TaskType::StartupIntegrity,
                                FunctionCode::Read,
                                Sequence::new(1)
                            ),
                        ]
                    );
                    TaskType::StartupIntegrity
                } else {
                    assert_eq!(harness.assoc_events.pop(), [disable_unsol]);
                    TaskType::DisableUnsolicited
                };

                harness.end_session(reason);
                assert_eq!(
                    harness.assoc_events.pop(),
                    [AssocInfoEvent::TaskFailure(task_type, err.into())]
                );
                harness.expect_nothing_sent();
            });
        }
    }
}

// catches removing an association that leaves its queued requests unanswered or fails them with
// another error, or tells the file reader of a queued read twice, once more when the task in
// progress ends
#[test]
fn queued_tasks_fail_with_no_such_association_when_the_association_is_removed() {
    let mut harness = create_association_with_time(AssociationConfig::quiet(), TestTime::Fixed);
    let _running = harness.operate(CommandMode::DirectOperate, crob());
    next_request(&mut harness, 0, FunctionCode::DirectOperate);

    let queued_command = harness.operate(CommandMode::SelectBeforeOperate, crob());
    let queued_read = harness.read(class_0());
    let queued_link_status = harness.check_link_status();
    let queued_time_sync = harness.synchronize_time(TimeSyncProcedure::Lan);
    let reader = RecordingReader::default();
    harness
        .read_file(
            "f.txt",
            FileReadConfig::default(),
            reader.clone().into(),
            None,
        )
        .unwrap();
    harness.assoc_events.pop();

    harness.remove_association(OUTSTATION);

    let err = TaskErrorDetail::NoSuchAssociation(OUTSTATION);
    assert_eq!(queued_command.take(), Some(Err(err.into())));
    assert_eq!(queued_read.take(), Some(Err(err.into())));
    assert_eq!(queued_link_status.take(), Some(Err(err.into())));
    assert_eq!(queued_time_sync.take(), Some(Err(err.into())));
    assert_eq!(reader.pop(), [ReaderEvent::Aborted(err.into())]);
    assert_eq!(harness.assoc_events.pop(), []);

    // past the running task's response timeout
    harness.advance(Duration::from_secs(2));
    assert_eq!(reader.pop(), []);
}

// catches a task whose association was removed while it waits that takes its response, or
// confirms it: its association no longer exists
#[test]
fn every_task_fails_with_no_such_association_when_removed_while_it_waits() {
    for con in [false, true] {
        for kind in KINDS {
            named_case(format!("{kind:?} con: {con}"), || {
                let mut started = start(kind);
                started.harness.remove_association(OUTSTATION);
                let response = kind.first_response(&started.request);
                let response = if con { with_con(response) } else { response };
                started.harness.process_response(&response);

                let err = TaskErrorDetail::NoSuchAssociation(OUTSTATION);
                assert_eq!(started.reply.take(), Some(kind.failed(err)));
                assert_eq!(started.harness.read_events.pop(), []);
                assert_eq!(started.harness.assoc_events.pop(), []);
                started.harness.expect_nothing_sent();
            });
        }
    }
}

// catches a request or poll for a removed association that is queued, or fails with another
// error, and a removal that leaves the master unable to serve the associations it still has
#[test]
fn requests_to_a_removed_association_fail_with_no_such_association() {
    let mut harness = create_association_with_time(AssociationConfig::quiet(), TestTime::Fixed);
    harness.remove_association(OUTSTATION);

    let err = TaskErrorDetail::NoSuchAssociation(OUTSTATION);
    for kind in KINDS {
        named_case(format!("{kind:?}"), || {
            assert_eq!(kind.request(&mut harness).take(), Some(kind.failed(err)));
        });
    }
    let poll = harness.try_add_poll(class_0(), Duration::from_secs(1));
    assert_eq!(
        poll.err(),
        Some(PollErrorDetail::NoSuchAssociation(OUTSTATION).into())
    );
    assert_eq!(harness.assoc_events.pop(), []);

    // the master still serves another association, and the first thing it writes is that
    // association's request
    harness
        .add_association(OTHER, AssociationConfig::quiet(), TestApp::new())
        .unwrap();
    let read = harness.association(OTHER).read(class_0());
    harness.expect_write_to(OTHER, &class_0_request(Sequence::new(0)));
    harness.process_response_from(OTHER, &empty_response(Sequence::new(0)));
    assert_eq!(read.take(), Some(Ok(())));
}

// catches a second association added for an address in use, which would take the first one's
// responses or replace it
#[test]
fn adding_an_association_fails_for_a_used_address() {
    let mut started = start(Kind::Read);
    let log = Log::default();
    let duplicate = started.harness.add_association(
        OUTSTATION,
        AssociationConfig::quiet(),
        TestApp::new().log(log.clone()),
    );
    assert_eq!(
        duplicate,
        Err(AssociationErrorDetail::DuplicateAddress(OUTSTATION).into())
    );

    // the existing association still handles its outstation
    started.expect_success();
    assert_eq!(
        started.harness.read_events.pop(),
        [
            ReadEvent::BeginFragment(ReadType::SinglePoll),
            ReadEvent::EndFragment(ReadType::SinglePoll),
        ]
    );
    assert_eq!(log.pop(), []);
}

// catches a response with the wrong sequence that a task takes, or that fails it
#[test]
fn every_task_ignores_a_response_with_the_wrong_sequence() {
    for_every_kind(|mut started| {
        started
            .harness
            .process_response(&empty_response(Sequence::new(1)));
        started.expect_waiting();
        started.expect_success();
    });
}

// catches an unsolicited response during a task that isn't processed or confirmed, or that the
// task takes as its response
#[test]
fn every_task_processes_and_confirms_unsolicited_responses_while_waiting() {
    for_every_kind(|mut started| {
        let harness = &mut started.harness;
        harness.respond_and_expect(
            &unsol_with_data(Sequence::new(5), 7, false),
            &unsol_confirm(Sequence::new(5)),
        );
        assert_eq!(
            harness.read_events.pop(),
            [
                ReadEvent::BeginFragment(ReadType::Unsolicited),
                ReadEvent::AnalogInput,
                ReadEvent::EndFragment(ReadType::Unsolicited),
            ]
        );
        assert_eq!(
            harness.assoc_events.pop(),
            [AssocInfoEvent::Unsolicited(false, Sequence::new(5))]
        );
        started.expect_waiting();
        started.expect_success();
    });
}

// catches fragments from another outstation that a task takes as its own, an unsolicited response
// processed by the wrong association or not confirmed to its outstation, and one from an address
// without an association that is processed or confirmed
#[test]
fn every_task_attributes_fragments_from_other_outstations_to_them() {
    for_every_kind(|mut started| {
        let other = Log::default();
        let harness = &mut started.harness;
        harness
            .add_association(
                OTHER,
                AssociationConfig::quiet(),
                TestApp::new().log(other.clone()),
            )
            .unwrap();

        // a solicited response with the expected sequence, from another outstation
        harness.process_response_from(OTHER, &empty_response(Sequence::new(0)));
        // an unsolicited response from another outstation is processed by its association
        harness.process_response_from(OTHER, &unsol_with_data(Sequence::new(3), 7, false));
        harness.expect_write_to(OTHER, &unsol_confirm(Sequence::new(3)));
        // and one from an address without an association is neither processed nor confirmed
        harness.process_response_from(UNKNOWN, &unsol_with_data(Sequence::new(4), 7, false));
        harness.process_response_from(UNKNOWN, &empty_response(Sequence::new(0)));

        started.expect_waiting();
        assert_eq!(started.harness.read_events.pop(), []);
        assert_eq!(
            other.pop(),
            [
                Entry::Read(ReadEvent::BeginFragment(ReadType::Unsolicited)),
                Entry::Read(ReadEvent::AnalogInput),
                Entry::Read(ReadEvent::EndFragment(ReadType::Unsolicited)),
                Entry::Info(AssocInfoEvent::Unsolicited(false, Sequence::new(3))),
            ]
        );
        started.expect_success();
        assert_eq!(other.pop(), []);
    });
}

/// A read response fragment with one analog input event
fn read_fragment(seq: Sequence, fir: bool, fin: bool, con: bool) -> Vec<u8> {
    response(
        ControlField::response(seq, fir, fin, con),
        Iin::default(),
        &analog_event(0x01, 7),
    )
}

// catches a read that doesn't expect the next sequence after each fragment, takes a repeated
// fragment, reports an unsolicited response between fragments inside the read's callbacks, or
// reaches another association
#[test]
fn read_callbacks_and_sequence_numbers_follow_the_fragments_in_order() {
    let mut harness = create_association(AssociationConfig::quiet());
    let log = Log::default();
    harness
        .add_association(
            OTHER,
            AssociationConfig::quiet(),
            TestApp::new().log(log.clone()),
        )
        .unwrap();

    let read = harness.association(OTHER).read(class_0());
    harness.expect_write_to(OTHER, &class_0_request(Sequence::new(0)));

    // the first fragment asks for a confirm, and the next one has the next sequence number
    harness.process_response_from(OTHER, &read_fragment(Sequence::new(0), true, false, true));
    harness.expect_write_to(OTHER, &solicited_confirm(Sequence::new(0)));
    // an unsolicited response between fragments is processed on its own
    harness.process_response_from(OTHER, &unsol_with_data(Sequence::new(9), 7, false));
    harness.expect_write_to(OTHER, &unsol_confirm(Sequence::new(9)));
    // a fragment that repeats the first sequence number is ignored
    harness.process_response_from(OTHER, &read_fragment(Sequence::new(0), false, true, false));
    harness.process_response_from(OTHER, &read_fragment(Sequence::new(1), false, true, false));

    assert_eq!(read.take(), Some(Ok(())));
    assert_eq!(
        log.pop(),
        [
            Entry::Info(AssocInfoEvent::TaskStart(
                TaskType::UserRead,
                FunctionCode::Read,
                Sequence::new(0)
            )),
            Entry::Read(ReadEvent::BeginFragment(ReadType::SinglePoll)),
            Entry::Read(ReadEvent::AnalogInput),
            Entry::Read(ReadEvent::EndFragment(ReadType::SinglePoll)),
            Entry::Read(ReadEvent::BeginFragment(ReadType::Unsolicited)),
            Entry::Read(ReadEvent::AnalogInput),
            Entry::Read(ReadEvent::EndFragment(ReadType::Unsolicited)),
            Entry::Info(AssocInfoEvent::Unsolicited(false, Sequence::new(9))),
            Entry::Read(ReadEvent::BeginFragment(ReadType::SinglePoll)),
            Entry::Read(ReadEvent::AnalogInput),
            Entry::Read(ReadEvent::EndFragment(ReadType::SinglePoll)),
            Entry::Info(AssocInfoEvent::TaskSuccess(
                TaskType::UserRead,
                FunctionCode::Read,
                Sequence::new(1)
            )),
        ]
    );
    // nothing reached the harness association
    assert_eq!(harness.read_events.pop(), []);
    assert_eq!(harness.assoc_events.pop(), []);
}

// catches a read that takes a first fragment without FIR
#[test]
fn read_fails_if_the_first_fragment_is_not_fir() {
    let mut started = start(Kind::Read);
    started
        .harness
        .process_response(&read_fragment(Sequence::new(0), false, true, false));
    started.expect_failure(TaskErrorDetail::NeverReceivedFir);
}

// catches a read that takes a later fragment with FIR
#[test]
fn read_fails_if_a_later_fragment_is_fir() {
    let mut started = start(Kind::Read);
    let harness = &mut started.harness;
    harness.respond_and_expect(
        &read_fragment(Sequence::new(0), true, false, true),
        &solicited_confirm(Sequence::new(0)),
    );
    harness.process_response(&read_fragment(Sequence::new(1), true, true, false));
    harness.read_events.pop();
    started.expect_failure(TaskErrorDetail::UnexpectedFir);
}

// catches a read's response timeout counted from its request rather than its last fragment
#[test]
fn read_times_out_one_response_timeout_after_the_last_fragment() {
    let mut started = start(Kind::Read);
    started.harness.advance(Duration::from_millis(500));
    started.harness.respond_and_expect(
        &read_fragment(Sequence::new(0), true, false, true),
        &solicited_confirm(Sequence::new(0)),
    );

    started.harness.advance(Duration::from_millis(999));
    started.expect_waiting();
    started.harness.advance(Duration::from_millis(1));
    started.expect_failure(TaskErrorDetail::ResponseTimeout);
}

// catches an OPERATE that doesn't wait a response timeout for its response, or waits only what
// remains of the SELECT's
#[test]
fn select_before_operate_times_out_waiting_for_the_operate_response() {
    let mut started = start(Kind::SelectBeforeOperate);
    started.harness.advance(Duration::from_millis(500));
    let echo = echo(&started.request);
    started.harness.process_response(&echo);
    next_request(&mut started.harness, 1, FunctionCode::Operate);

    started.harness.advance(Duration::from_millis(999));
    started.expect_waiting();
    started.harness.advance(Duration::from_millis(1));
    started.expect_failure(TaskErrorDetail::ResponseTimeout);
}

// catches an attribute write whose variation can't carry a value that is sent instead of rejected
#[test]
fn writing_an_attribute_whose_variation_cannot_carry_a_value_sends_nothing() {
    let mut harness = create_association(AssociationConfig::quiet());

    for variation in [
        0,
        var::ALL_ATTRIBUTES_REQUEST,
        var::LIST_OF_ATTRIBUTE_VARIATIONS,
    ] {
        named_case(variation, || {
            let headers = Request::new().add_attribute(OwnedAttribute::new(
                AttrSet::Default,
                variation,
                OwnedAttrValue::UnsignedInt(0),
            ));
            let result = harness.send_and_expect_empty_response(FunctionCode::Write, headers);
            let err = BadEncoding::Attribute(BadAttribute::BadVariation(variation));
            assert_eq!(result.take(), Some(Err(err.into())));
            harness.expect_nothing_sent();
        });
    }
}

// catches a read of g0v0, which has no defined meaning, that is sent instead of rejected, as a
// read, as a request expecting an empty response, or as a poll
#[test]
fn reading_group0_var0_sends_nothing() {
    let mut harness = create_association(AssociationConfig::quiet());
    let g0v0 = Variation::Group0(0);
    let err: TaskError = BadEncoding::UndefinedVariation(g0v0).into();

    let read = harness.read(ReadRequest::new().add_all_objects(g0v0));
    assert_eq!(read.take(), Some(Err(err)));
    harness.expect_nothing_sent();

    let request = Request::new().add_all_objects(g0v0);
    let result = harness.send_and_expect_empty_response(FunctionCode::Read, request);
    assert_eq!(result.take(), Some(Err(err)));
    harness.expect_nothing_sent();

    let poll = harness.add_poll(
        ReadRequest::new().add_all_objects(g0v0),
        Duration::from_secs(3600),
    );
    harness.assoc_events.pop();
    harness.demand_poll(poll);
    harness.expect_silence_for(Duration::from_secs(1));
    assert_eq!(
        harness.assoc_events.pop(),
        [
            AssocInfoEvent::TaskStart(TaskType::PeriodicPoll, FunctionCode::Read, Sequence::new(2)),
            AssocInfoEvent::TaskFailure(TaskType::PeriodicPoll, err),
        ]
    );
}

// ---------- on the Tokio driver ----------

/// A master over the real link and transport whose association, with the fixed system time,
/// reports its tasks to the returned queue
async fn link_harness_with_fixed_time() -> (LinkHarness, AssocInfoEventQueue) {
    let app = TestApp::new().time(TestTime::Fixed);
    let events = app.assoc_events();
    let harness = LinkHarness::create(master_config(), LinkErrorMode::Discard, app).await;
    (harness, events)
}

/// Take the master's next request, which must go to `destination`, check its sequence and
/// function code, and return it
async fn next_link_request(
    harness: &mut LinkHarness,
    destination: EndpointAddress,
    seq: u8,
    function: FunctionCode,
) -> Vec<u8> {
    let request = harness.pop_request_to(destination).await;
    assert_eq!(request[..2], [0xC0 | seq, function.as_u8()]);
    request
}

/// Read `request` through `association`, as a task the test can wait for
fn spawn_read(
    association: AssociationHandle<TestApp>,
    request: ReadRequest,
) -> JoinHandle<Result<(), TaskError>> {
    tokio::spawn(async move { association.read(request).await })
}

// catches a task completed once its response is handled, before the confirm the response asks for
// is written, so a failed confirm write leaves it reported as a success. On the Tokio driver, which
// does the write. Also catches a handle or driver that drops an argument of any kind of request,
// or replaces it with a constant: the request must be the one the core harness sends
#[tokio::test(start_paused = true)]
async fn every_task_fails_with_an_io_error_when_its_confirm_write_fails() {
    watchdog(async {
        let err = IoFault::from(ErrorKind::BrokenPipe);
        for kind in KINDS {
            let (mut harness, mut events) = link_harness_with_fixed_time().await;
            let reply = kind.spawn(harness.association.clone());
            let request = harness.pop_request_to(OUTSTATION).await;
            // what the core sends for the same arguments, without the handle and the driver
            assert_eq!(request, start(kind).request, "{kind:?}");

            let response = with_con(kind.first_response(&request));
            harness.io.read(&fragment(OUTSTATION, &response));
            harness.io.write_error(ErrorKind::BrokenPipe);

            assert_eq!(
                reply.await.unwrap(),
                kind.failed(TaskErrorDetail::Io(err)),
                "{kind:?}"
            );
            assert_eq!(
                harness.session.await.unwrap().0,
                RunError::Io(err),
                "{kind:?}"
            );
            assert_eq!(
                events.pop(),
                [
                    kind.start_event(),
                    kind.failure_event(TaskErrorDetail::Io(err))
                ],
                "{kind:?}"
            );
        }
    })
    .await;
}

// catches a driver that doesn't end the session when the connection drops, or doesn't fail the
// task in progress and the queued requests with the I/O error. On the Tokio driver, which reads
// the connection
#[tokio::test(start_paused = true)]
async fn a_dropped_connection_fails_the_task_in_progress_and_the_queued_requests_with_its_error() {
    watchdog(async {
        let err = IoFault::from(ErrorKind::ConnectionReset);
        let (mut harness, mut events) = LinkHarness::reporting().await;
        let running = spawn_read(harness.association.clone(), class_0());
        next_link_request(&mut harness, OUTSTATION, 0, FunctionCode::Read).await;
        // queued directly, so that the receiver tells a completed promise from a dropped one
        let (promise, queued) = Promise::one_shot();
        harness
            .association
            .send_request(RequestMsg::Read(class_0(), promise))
            .await
            .unwrap();
        barrier(&mut harness.master).await;

        harness.io.read_error(ErrorKind::ConnectionReset);
        let failed = Err(TaskErrorDetail::Io(err).into());
        assert_eq!(running.await.unwrap(), failed);
        assert_eq!(queued.await, Ok(failed));
        assert_eq!(harness.session.await.unwrap().0, RunError::Io(err));
        assert_eq!(
            events.pop(),
            [
                Kind::Read.start_event(),
                Kind::Read.failure_event(TaskErrorDetail::Io(err))
            ]
        );
    })
    .await;
}

// catches a driver that ends the session when a task fails, as a reader that reports a fragment
// whose application header doesn't parse as a fault of the connection would. On the Tokio driver,
// which reads the fragment
#[tokio::test(start_paused = true)]
async fn a_task_failed_by_a_malformed_fragment_leaves_the_session_running() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let read = spawn_read(harness.association.clone(), class_0());
        harness
            .expect_request(0, &class_0_request(Sequence::new(0)))
            .await;
        harness.read(&fragment(OUTSTATION, MALFORMED[0])).await;
        assert_eq!(read.await.unwrap(), Err(TaskErrorDetail::Transport.into()));

        let read = spawn_read(harness.association.clone(), class_0());
        harness
            .expect_request(1, &class_0_request(Sequence::new(1)))
            .await;
        harness
            .read(&fragment(OUTSTATION, &empty_response(Sequence::new(1))))
            .await;
        assert_eq!(read.await.unwrap(), Ok(()));
        assert!(!harness.session.is_finished());
    })
    .await;
}

// catches a driver that doesn't report a refused association or poll to the handle that asked
// for it, or doesn't remove the association a handle asks it to, and a handle that removes another
// association than its own. On the Tokio driver, which takes these messages from the handles
#[tokio::test(start_paused = true)]
async fn the_driver_adds_and_removes_associations_as_the_handles_ask() {
    watchdog(async {
        for via_association in [false, true] {
            let harness = LinkHarness::new().await;
            let duplicate = harness
                .master
                .add_association(OUTSTATION, AssociationConfig::quiet(), TestApp::new())
                .await;
            assert_eq!(
                duplicate.err(),
                Some(AssociationErrorDetail::DuplicateAddress(OUTSTATION).into())
            );

            let stale = harness.association.clone();
            if via_association {
                harness.association.clone().remove().await.unwrap();
            } else {
                harness.master.remove_association(OUTSTATION).await.unwrap();
            }
            let err = TaskErrorDetail::NoSuchAssociation(OUTSTATION);
            assert_eq!(
                stale.read(class_0()).await,
                Err(err.into()),
                "{via_association}"
            );
            let poll = stale.add_poll(class_0(), Duration::from_secs(1)).await;
            assert_eq!(
                poll.err(),
                Some(PollErrorDetail::NoSuchAssociation(OUTSTATION).into()),
                "{via_association}"
            );
        }
    })
    .await;
}

// catches a shutdown, here when the last handle is dropped, that drops the promises of the task in
// progress, of the requests its association queued, or of the file reader, instead of failing
// them with `Shutdown`. On the Tokio driver, which ends the session and drains its queue
#[tokio::test(start_paused = true)]
async fn running_and_queued_tasks_complete_their_promises_on_shutdown() {
    watchdog(async {
        let (mut harness, mut events) = LinkHarness::reporting().await;

        // tasks queued directly, so that no requester holds a handle to the master and the
        // receivers tell a completed promise from a dropped one
        let (promise, running) = Promise::one_shot();
        harness
            .association
            .send_request(RequestMsg::Operate(
                CommandMode::DirectOperate,
                crob(),
                promise,
            ))
            .await
            .unwrap();
        next_link_request(&mut harness, OUTSTATION, 0, FunctionCode::DirectOperate).await;

        let (promise, queued_command) = Promise::one_shot();
        harness
            .association
            .send_request(RequestMsg::Operate(
                CommandMode::SelectBeforeOperate,
                crob(),
                promise,
            ))
            .await
            .unwrap();
        let (promise, queued_read) = Promise::one_shot();
        harness
            .association
            .send_request(RequestMsg::Read(class_0(), promise))
            .await
            .unwrap();
        let (promise, queued_link_status) = Promise::one_shot();
        harness
            .association
            .send_request(RequestMsg::CheckLinkStatus(promise))
            .await
            .unwrap();
        let reader = RecordingReader::default();
        harness
            .association
            .read_file(
                "f.txt",
                FileReadConfig::default(),
                reader.clone().into(),
                None,
            )
            .await
            .unwrap();
        barrier(&mut harness.master).await;

        let LinkHarness {
            master,
            association,
            session,
            ..
        } = harness;
        drop(association);
        drop(master);
        assert_eq!(
            session.await.unwrap().0,
            RunError::Stop(StopReason::Shutdown)
        );

        let shutdown = Err(TaskErrorDetail::Shutdown.into());
        assert_eq!(running.await, Ok(shutdown));
        assert_eq!(queued_command.await, Ok(shutdown));
        assert_eq!(queued_read.await, Ok(Err(TaskErrorDetail::Shutdown.into())));
        assert_eq!(
            queued_link_status.await,
            Ok(Err(TaskErrorDetail::Shutdown.into()))
        );
        assert_eq!(
            reader.pop(),
            [ReaderEvent::Aborted(TaskErrorDetail::Shutdown.into())]
        );
        assert_eq!(
            events.pop(),
            [
                AssocInfoEvent::TaskStart(
                    TaskType::Command,
                    FunctionCode::DirectOperate,
                    Sequence::new(0)
                ),
                AssocInfoEvent::TaskFailure(TaskType::Command, TaskErrorDetail::Shutdown.into()),
            ]
        );
    })
    .await;
}

// catches a completion that fails when its requester has gone away, as one that panics on an
// abandoned receiver would: the session would end in a panic instead of shutting down. On the
// Tokio driver, whose promises complete the requesters
#[tokio::test(start_paused = true)]
async fn the_last_handle_dropped_after_the_requester_went_away_shuts_the_session_down() {
    watchdog(async {
        let (mut harness, mut events) = LinkHarness::reporting().await;
        let read = spawn_read(harness.association.clone(), class_0());
        next_link_request(&mut harness, OUTSTATION, 0, FunctionCode::Read).await;
        // the requester holds a handle to the master, so it goes away first
        read.abort();
        assert_eq!(read.await.err().map(|err| err.is_cancelled()), Some(true));

        let LinkHarness {
            master,
            association,
            session,
            ..
        } = harness;
        drop(association);
        drop(master);
        assert_eq!(
            session.await.unwrap().0,
            RunError::Stop(StopReason::Shutdown)
        );
        assert_eq!(
            events.pop(),
            [
                Kind::Read.start_event(),
                Kind::Read.failure_event(TaskErrorDetail::Shutdown)
            ]
        );
    })
    .await;
}

// catches a shutdown observed around the whole task, which drops a callback in progress
#[tokio::test(start_paused = true)]
async fn shutdown_lets_a_pending_end_fragment_complete_before_the_session_ends() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let (entered_tx, entered) = tokio::sync::oneshot::channel();
        let (open, gate) = tokio::sync::oneshot::channel();
        let (finished_tx, mut finished) = tokio::sync::oneshot::channel();
        let gate = Gate {
            entered: entered_tx,
            gate,
            finished: finished_tx,
        };
        let association = harness
            .master
            .add_association(OTHER, AssociationConfig::quiet(), TestApp::new().gate(gate))
            .await
            .unwrap();

        let read = spawn_read(association, class_0());
        next_link_request(&mut harness, OTHER, 0, FunctionCode::Read).await;
        harness
            .read(&fragment(
                OTHER,
                &read_fragment(Sequence::new(0), true, true, false),
            ))
            .await;
        entered.await.unwrap();

        harness.master.shutdown();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!harness.session.is_finished());

        open.send(()).unwrap();
        assert_eq!(
            harness.session.await.unwrap().0,
            RunError::Stop(StopReason::Shutdown)
        );
        assert_eq!(finished.try_recv(), Ok(()));
        // the final response needed no confirm, so the read completed before shutdown was seen
        assert_eq!(read.await.unwrap(), Ok(()));
    })
    .await;
}

// catches an unraced write, which stalls the task forever, and a race that reports a link error
#[tokio::test(start_paused = true)]
async fn shutdown_during_a_stalled_write_ends_the_session_without_a_link_error() {
    watchdog(async {
        let (master, rx) = MasterChannel::create(DEFAULT_QUEUE_SIZE);
        let mut task = MasterTask::new(
            Enabled::Yes,
            ReceiveConfig::stream(LinkErrorMode::Close),
            MasterChannelConfig::new(MasterConfig::new(EndpointAddress::raw(1))),
            rx,
        );
        // smaller than any request, so the first write stalls
        let (stream, _peer) = tokio::io::duplex(4);
        let mut phys = PhysLayer::duplex(stream);
        let run = tokio::spawn(async move {
            let err = task.run(&mut phys, None).await;
            task.finish().await;
            err
        });

        let association = master
            .add_association(OUTSTATION, AssociationConfig::quiet(), TestApp::new())
            .await
            .unwrap();
        let read = spawn_read(association, class_0());
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!run.is_finished());

        master.shutdown();
        assert_eq!(run.await.unwrap(), RunError::Stop(StopReason::Shutdown));
        assert_eq!(read.await.unwrap(), Err(TaskErrorDetail::Shutdown.into()));
    })
    .await;
}

// catches resetting the associations before draining the request queue: the read still in the
// queue would be aborted after the one already handed to its association
#[tokio::test(start_paused = true)]
async fn shutdown_fails_queued_requests_before_those_of_the_associations() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let running = spawn_read(harness.association.clone(), class_0());
        next_link_request(&mut harness, OUTSTATION, 0, FunctionCode::Read).await;

        let aborted = Arc::new(Mutex::new(Vec::new()));
        let association = harness.association.clone();
        let read_file = |tag| {
            let reader = TestFileReader::Tagged(tag, aborted.clone());
            let association = association.clone();
            async move {
                association
                    .read_file("f.txt", FileReadConfig::default(), reader, None)
                    .await
                    .unwrap()
            }
        };
        // waits behind the running read in its association's queue
        read_file('a').await;
        barrier(&mut harness.master).await;
        // still in the request queue when the shutdown is seen: queuing it doesn't yield
        read_file('q').await;
        harness.master.shutdown();

        assert_eq!(
            harness.session.await.unwrap().0,
            RunError::Stop(StopReason::Shutdown)
        );
        let shutdown: FileError = TaskErrorDetail::Shutdown.into();
        assert_eq!(*aborted.lock().unwrap(), [('q', shutdown), ('a', shutdown)]);
        assert_eq!(
            running.await.unwrap(),
            Err(TaskErrorDetail::Shutdown.into())
        );
    })
    .await;
}

// catches a directory read drained from the request queue at shutdown whose caller doesn't get
// `Shutdown`, as when the handle reports the dropped reply as another error
#[tokio::test(start_paused = true)]
async fn a_directory_read_drained_at_shutdown_fails_with_the_shutdown() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        barrier(&mut harness.master).await;

        let association = harness.association.clone();
        let mut read = pin!(association.read_directory("dir", DirReadConfig::default(), None));
        // queued, and waiting for its reply: still in the request queue when the shutdown is seen
        assert!(poll_once(read.as_mut()).is_pending());
        harness.master.shutdown();

        assert_eq!(
            harness.session.await.unwrap().0,
            RunError::Stop(StopReason::Shutdown)
        );
        let entries = read.await.map(|entries| entries.len());
        assert_eq!(entries, Err(TaskErrorDetail::Shutdown.into()));
    })
    .await;
}

// catches a session that only observes shutdown while waiting or writing: the second read, queued
// with the first, would start after the first one's callback requested shutdown
#[tokio::test(start_paused = true)]
async fn a_shutdown_requested_by_a_task_callback_starts_no_other_task() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let app = TestApp::new().shutdown_on_failure(harness.master.clone());
        let mut events = app.assoc_events();
        let other = harness
            .master
            .add_association(OTHER, AssociationConfig::quiet(), app)
            .await
            .unwrap();
        let _running = spawn_read(harness.association.clone(), class_0());
        next_link_request(&mut harness, OUTSTATION, 0, FunctionCode::Read).await;
        // neither can be formatted, so the first fails without waiting. Both wait in the other
        // association's queue for the running read
        let _reads = tokio::spawn(async move {
            let read = || other.read(ReadRequest::new().add_all_objects(Variation::Group0(0)));
            tokio::join!(read(), read())
        });
        tokio::task::yield_now().await;
        barrier(&mut harness.master).await;

        harness
            .read(&fragment(OUTSTATION, &empty_response(Sequence::new(0))))
            .await;
        assert_eq!(
            harness.session.await.unwrap().0,
            RunError::Stop(StopReason::Shutdown)
        );
        let starts: Vec<_> = events
            .pop()
            .into_iter()
            .filter(|event| matches!(event, AssocInfoEvent::TaskStart(..)))
            .collect();
        assert_eq!(
            starts,
            [AssocInfoEvent::TaskStart(
                TaskType::UserRead,
                FunctionCode::Read,
                Sequence::new(0)
            )]
        );
    })
    .await;
}

// catches a session that ends with the link error after the failed task's callback requested
// shutdown: the queued read would fail with the link error, and the connection would report a
// disconnect and wait to reconnect before shutting down
#[tokio::test(start_paused = true)]
async fn a_shutdown_requested_as_the_link_fails_ends_the_session_with_shutdown() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let app = TestApp::new().shutdown_on_failure(harness.master.clone());
        let other = harness
            .master
            .add_association(OTHER, AssociationConfig::quiet(), app)
            .await
            .unwrap();
        let _poll = other
            .add_poll(class_0(), Duration::from_secs(1))
            .await
            .unwrap();
        next_link_request(&mut harness, OTHER, 0, FunctionCode::Read).await;
        let queued = spawn_read(harness.association.clone(), class_0());
        barrier(&mut harness.master).await;

        harness.io.read_error(ErrorKind::ConnectionReset);
        assert_eq!(
            harness.session.await.unwrap().0,
            RunError::Stop(StopReason::Shutdown)
        );
        assert_eq!(queued.await.unwrap(), Err(TaskErrorDetail::Shutdown.into()));
    })
    .await;
}

// catches a session that checks for shutdown only after scheduling: the scheduler would ask for
// the time to prepare the queued time sync after the read's callback requested shutdown
#[tokio::test(start_paused = true)]
async fn a_shutdown_requested_by_a_task_callback_runs_no_scheduler_callback() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let time_requests = Arc::new(AtomicUsize::new(0));
        let app = TestApp::new()
            .time(TestTime::None(time_requests.clone()))
            .shutdown_on_failure(harness.master.clone());
        let association = harness
            .master
            .add_association(OTHER, AssociationConfig::quiet(), app)
            .await
            .unwrap();
        let read = spawn_read(association.clone(), class_0());
        next_link_request(&mut harness, OTHER, 0, FunctionCode::Read).await;
        // waits behind the read, which times out
        let sync =
            tokio::spawn(async move { association.synchronize_time(TimeSyncProcedure::Lan).await });

        assert_eq!(
            harness.session.await.unwrap().0,
            RunError::Stop(StopReason::Shutdown)
        );
        assert_eq!(
            read.await.unwrap(),
            Err(TaskErrorDetail::ResponseTimeout.into())
        );
        assert_eq!(sync.await.unwrap(), Err(TaskErrorDetail::Shutdown.into()));
        assert_eq!(time_requests.load(Ordering::SeqCst), 0);
    })
    .await;
}
