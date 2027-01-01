// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The outcome of every kind of task with a response, as its requester and the
//! application's diagnostics see it, for each way the task can end, and how responses that don't
//! belong to the task are handled while it waits
//!
//! The tables run on the synchronous core harness. How dnp3's Tokio I/O loop ends a session, drains
//! the handles' queue at shutdown, and fails a task whose write fails runs in that loop, at the
//! end of the file.

use crate::app::EventClasses;
use crate::app::FileStatus;
use crate::app::FileType;
use crate::app::Group70Var7;
use crate::app::Timestamp;
use crate::master::AuthKey;
use crate::master::BadAttribute;
use crate::master::BlockNumber;
use crate::master::Classes;
use crate::master::CommandBuilder;
use crate::master::CommandError;
use crate::master::CommandHeaders;
use crate::master::CommandMode;
use crate::master::DeadBandHeader;
use crate::master::EmptyResponseFunction;
use crate::master::FileError;
use crate::master::FileHandle;
use crate::master::FileReadConfig;
use crate::master::OpenFile;
use crate::master::OpenFileRequest;
use crate::master::OpenMode;
use crate::master::ReadAction;
use crate::master::ReadRequest;
use crate::master::ReadType;
use crate::master::Request;
use crate::master::TaskError;
use crate::master::TaskType;
use crate::master::TimeSyncError;
use crate::master::TimeSyncProcedure;
use crate::master::request::CommandSupport;
use crate::master::tests::file::auth_response;
use crate::master::tests::file::file_status_response;
use crate::master::tests::file::file_transport_response;
use crate::master::tests::file::file_transport_status_response;
use crate::master::tests::file::last_block;
use crate::master::tests::harness::AssocInfoEvent;
use crate::master::tests::harness::Entry;
use crate::master::tests::harness::Log;
use crate::master::tests::harness::OTHER;
use crate::master::tests::harness::ReadEvent;
use crate::master::tests::harness::TestApp;
use crate::master::tests::harness::TestTime;
use crate::master::tests::harness::requests::{
    AUTH_REQUEST, OpenFields, close_file_request, credentials, free_format_response,
    get_file_info_request, latch_on_3_request, open_file_request, write_file_block_request,
};
use crate::util::clock::MonotonicTime;
use crate::util::test_support::Sent;
use crate::util::test_support::named_case;
use core::time::Duration;

use crate::app::attr::{AttrSet, OwnedAttrValue, OwnedAttribute, var};
use crate::app::control::{CommandStatus, Group12Var1, OpType};
use crate::app::{
    BufferSize, ControlField, FunctionCode, Iin, Iin1, Iin2, ObjectParseError, Period,
    PermissionSet, Permissions, Sequence, Variation,
};
use crate::link::EndpointAddress;
use crate::master::association::AssociationConfig;
use crate::master::error::{
    AssociationErrorDetail, BadEncoding, CommandErrorDetail, CommandResponseError, PollErrorDetail,
    TaskErrorDetail, TimeSyncErrorDetail,
};
use crate::master::file::FileErrorDetail;
use crate::master::session::core_harness::{
    MasterHarness, TestMaster, Transmission, create_association, create_association_as_configured,
    create_association_with_master, create_association_with_time, master,
};
use crate::master::test_fixtures::Slot;
use crate::master::tests::file::{ReaderEvent, RecordingReader};
use crate::master::tests::harness::requests::{
    class_0, class_0_request, disable_unsol_request, empty_response, empty_response_custom_iin,
    integrity_poll_request, read_fragment, solicited_confirm, unsol_confirm, unsol_null,
    unsol_with_data, with_con,
};
use crate::util::end::EndReason;

pub(super) const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);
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

// The arguments of the file requests. Each request has its own path, and none of the arguments is
// a default, so a handle or I/O loop that drops one, or replaces it with a constant, makes another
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
fn directory_config() -> FileReadConfig {
    FileReadConfig {
        max_block_size: 300,
        max_file_size: Some(100),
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
                    EmptyResponseFunction::ImmediateFreeze,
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
                    OpenFileRequest::new(OPEN_PATH, OpenMode::Append, open_permissions())
                        .auth_key(AuthKey::new(OPEN_AUTH_KEY))
                        .file_size(OPEN_FILE_SIZE)
                        .max_block_size(OPEN_MAX_BLOCK_SIZE),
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

    /// The reply of a task that failed with `err`, each error built as the requester gets it
    pub(super) fn failed(self, err: TaskErrorDetail) -> Reply {
        let file = FileError(FileErrorDetail::Task(err));
        match self {
            Kind::Read => Reply::Read(Err(TaskError(err))),
            Kind::DirectOperate | Kind::SelectBeforeOperate => {
                Reply::Command(Err(CommandError(CommandErrorDetail::Task(err))))
            }
            Kind::ColdRestart => Reply::Restart(Err(TaskError(err))),
            Kind::EmptyResponse | Kind::DeadBands => Reply::Write(Err(TaskError(err))),
            Kind::TimeSync => Reply::TimeSync(Err(TimeSyncError(TimeSyncErrorDetail::Task(err)))),
            Kind::AuthFile => Reply::AuthKey(Err(file)),
            Kind::OpenFile => Reply::Open(Err(file)),
            Kind::CloseFile | Kind::WriteFileBlock => Reply::File(Err(file)),
            Kind::GetFileInfo => Reply::Info(Err(file)),
            Kind::ReadDirectory => Reply::Directory(Err(file)),
        }
    }

    /// The objects of the request [`Self::request`] makes, written out literally. Time
    /// synchronization and directory reads aren't written out: they take several requests
    pub(super) fn request_objects(self) -> Vec<u8> {
        let request = match self {
            Kind::Read => class_0_request(Sequence::new(0)),
            Kind::DirectOperate | Kind::SelectBeforeOperate => {
                latch_on_3_request(FunctionCode::DirectOperate, 0)
            }
            Kind::ColdRestart => return vec![],
            // all counters
            Kind::EmptyResponse => return vec![20, 0, 0x06],
            // g34v1, a deadband of 100 at index 1
            Kind::DeadBands => return vec![34, 1, 0x17, 1, 1, 100, 0],
            Kind::AuthFile => AUTH_REQUEST.to_vec(),
            Kind::OpenFile => open_file_request(
                0,
                OPEN_PATH,
                OpenFields {
                    auth_key: OPEN_AUTH_KEY,
                    file_size: OPEN_FILE_SIZE,
                    // append
                    mode: 3,
                    max_block_size: OPEN_MAX_BLOCK_SIZE,
                    permissions: 0x01FF,
                },
            ),
            Kind::CloseFile => close_file_request(0xC0, HANDLE),
            // block 2, the last
            Kind::WriteFileBlock => write_file_block_request(0, HANDLE, 0x8000_0002, &[1, 2, 3]),
            Kind::GetFileInfo => get_file_info_request(0, INFO_PATH),
            Kind::TimeSync | Kind::ReadDirectory => panic!("{self:?} takes several requests"),
        };
        request[2..].to_vec()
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
            Kind::AuthFile => auth_response(0, 42),
            Kind::OpenFile => file_status_response(0, HANDLE, 8, 512, FileStatus::Success),
            Kind::CloseFile => file_status_response(0, HANDLE, 0, 0, FileStatus::Success),
            Kind::WriteFileBlock => {
                file_transport_status_response(0, HANDLE, last_block(2), FileStatus::Success)
            }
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
        let (response, last) = self.final_response(harness, request, con);
        answer(harness, con, response);
        last
    }

    /// Answer every request but the last that the task needs to succeed, with CON set in every
    /// response if `con`. Returns the successful response to the last request, and its sequence
    fn final_response(
        self,
        harness: &mut MasterHarness,
        request: &[u8],
        con: bool,
    ) -> (Vec<u8>, Sequence) {
        let first = self.first_response(request);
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
            | Kind::GetFileInfo => (first, Sequence::new(0)),
            Kind::SelectBeforeOperate => {
                answer(harness, con, first);
                let operate = next_request(harness, 1, FunctionCode::Operate);
                (echo(&operate), Sequence::new(1))
            }
            Kind::TimeSync => {
                answer(harness, con, first);
                next_request(harness, 1, FunctionCode::Write);
                (empty_response(Sequence::new(1)), Sequence::new(1))
            }
            Kind::ReadDirectory => {
                answer(harness, con, first);
                next_request(harness, 1, FunctionCode::Read);
                answer(
                    harness,
                    con,
                    file_transport_response(1, HANDLE, last_block(0), &[]),
                );
                next_request(harness, 2, FunctionCode::CloseFile);
                (
                    file_status_response(2, HANDLE, 0, 0, FileStatus::Success),
                    Sequence::new(2),
                )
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
struct Started<'a> {
    kind: Kind,
    harness: MasterHarness<'a>,
    reply: Pending,
    request: Vec<u8>,
}

/// A master whose association runs no automatic tasks and has the fixed system time, for [`start`]
fn owner() -> TestMaster {
    create_association_with_time(AssociationConfig::quiet(), TestTime::Fixed)
}

/// A task of `kind` started in a session of `owner`, from [`owner`]
fn start(owner: &mut TestMaster, kind: Kind) -> Started<'_> {
    let mut harness = owner.begin();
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

impl Started<'_> {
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
fn for_every_kind<F: Fn(Started<'_>)>(test: F) {
    for kind in KINDS {
        named_case(format!("{kind:?}"), || test(start(&mut owner(), kind)));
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
                start(&mut owner(), kind).expect_success_with(con);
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

/// Catches a response timeout capped at one hour, as the old maximum was: a response timeout of
/// two hours fires at two hours, not at one.
#[test]
fn a_response_timeout_longer_than_an_hour_is_used_as_set() {
    let config = AssociationConfig::quiet().response_timeout(Period::from_secs(7200));
    let mut owner = create_association_as_configured(config, TestTime::Fixed);
    let mut started = start(&mut owner, Kind::Read);
    started.harness.advance(Duration::from_secs(3600));
    started.expect_waiting();
    started.harness.advance(Duration::from_millis(3_599_999));
    started.expect_waiting();
    started.harness.advance(Duration::from_millis(1));
    started.expect_failure(TaskErrorDetail::ResponseTimeout);
}

/// Catches a response deadline that doesn't saturate when the timeout added to the time of the
/// request's write overflows, and so falls due at once instead of never
#[test]
fn a_response_timeout_too_long_for_the_clock_saturates_its_deadline() {
    let config = AssociationConfig::quiet().response_timeout(Period::saturating(Duration::MAX));
    let mut owner = create_association_as_configured(config, TestTime::Fixed);
    let mut harness = owner.begin();
    harness.advance(Duration::from_secs(1));
    let reply = Kind::Read.request(&mut harness);
    next_request(&mut harness, 0, FunctionCode::Read);

    let end_of_time = MonotonicTime::from_elapsed(Duration::MAX);
    assert_eq!(harness.deadline(), Some(end_of_time));
    assert_eq!(reply.take(), None);
}

// catches a response with IIN2 errors that a task accepts, fails with another error, or doesn't
// confirm when it asks for a confirm
#[test]
fn every_task_fails_when_its_response_is_rejected_by_iin2() {
    for con in [false, true] {
        for kind in KINDS {
            named_case(format!("{kind:?} con: {con}"), || {
                let mut owner = owner();
                let mut started = start(&mut owner, kind);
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

// catches a fragment without FIR that a task awaiting its response takes as that response, fails
// on, confirms or answers, acts on its IIN, or that restarts its response timeout: whatever its
// sequence, FIN and CON, it's discarded, and the task goes on waiting for its response
#[test]
fn every_task_discards_a_fragment_without_fir_while_awaiting_its_response() {
    for_every_kind(|mut started| {
        started.harness.advance(Duration::from_millis(500));
        let deadline = started.harness.deadline();
        // without FIR, with the request's sequence: FIN and CON, CON alone, FIN alone, neither;
        // then FIN and CON with the next sequence. Each reports a restart, which isn't acted on.
        for control in [0x60, 0x20, 0x40, 0x00, 0x61] {
            started
                .harness
                .process_response(&[control, 0x81, 0x80, 0x00]);
            started.expect_waiting();
            assert_eq!(started.harness.read_events.pop(), []);
            assert_eq!(started.harness.deadline(), deadline);
        }
        started.expect_success();
    });
}

// catches a parseable response with the wrong objects that a task accepts, or doesn't confirm when
// it asks for a confirm
#[test]
fn every_task_fails_on_a_response_with_unexpected_objects() {
    for con in [false, true] {
        for kind in KINDS.into_iter().filter(|kind| !kind.is_read()) {
            named_case(format!("{kind:?} con: {con}"), || {
                let mut owner = owner();
                let mut started = start(&mut owner, kind);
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
                let mut owner = owner();
                let mut started = start(&mut owner, kind);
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
                let mut owner = owner();
                let mut started = start(&mut owner, kind);
                started.harness.process_response(fragment);
                started.expect_failure(TaskErrorDetail::MalformedHeader);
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
// the session ends, or isn't failed at all, for each reason the I/O loop ends a session with
#[test]
fn every_task_fails_with_the_reason_its_session_ends() {
    let reasons = vec![
        (EndReason::Disconnected, TaskErrorDetail::Disconnected),
        (EndReason::Disabled, TaskErrorDetail::Disabled),
        (EndReason::Shutdown, TaskErrorDetail::Shutdown),
    ];
    // an I/O cause, which only std has
    #[cfg(feature = "std")]
    let reasons = {
        let reset = crate::util::end::IoFault::from(std::io::ErrorKind::ConnectionReset);
        let mut reasons = reasons;
        reasons.push((EndReason::Io(reset), TaskErrorDetail::Io(reset)));
        reasons
    };
    for (reason, err) in reasons {
        for kind in KINDS {
            named_case(format!("{kind:?} {reason:?}"), || {
                let mut owner = owner();
                let mut started = start(&mut owner, kind);
                let queued = started.harness.read(class_0());

                started.harness.end_session(reason);
                started.expect_failure(err);
                assert_eq!(queued.take(), Some(Err(err.into())));
                started.harness.expect_nothing_sent();
            });
        }
    }
}

/// What leaves the confirm of a task's response unsent
#[derive(Copy, Clone, Debug)]
enum Unsent {
    /// the session ends
    SessionEnds,
    /// the task's association is removed
    Removed,
}

const UNSENT: [Unsent; 2] = [Unsent::SessionEnds, Unsent::Removed];

impl Unsent {
    /// The error a task with more to request fails with
    fn error(self) -> TaskErrorDetail {
        match self {
            Unsent::SessionEnds => TaskErrorDetail::Disabled,
            Unsent::Removed => TaskErrorDetail::NoSuchAssociation(OUTSTATION),
        }
    }

    /// What the application's diagnostics see of a task of `kind` whose response ended it with
    /// `end`: a read ends only once its confirm is written or left unsent
    fn events_of_ended(self, kind: Kind, end: AssocInfoEvent) -> Vec<AssocInfoEvent> {
        match kind {
            Kind::Read => self.events(end),
            _ => vec![end],
        }
    }

    /// Leave the staged confirm unsent
    fn apply(self, harness: &mut MasterHarness) {
        match self {
            Unsent::SessionEnds => harness.end_session(EndReason::Disabled),
            Unsent::Removed => harness.remove_association(OUTSTATION),
        }
    }

    /// What the application's diagnostics see of a task that ends with `end` once its confirm is
    /// left unsent: nothing if its association was removed
    fn events(self, end: AssocInfoEvent) -> Vec<AssocInfoEvent> {
        match self {
            Unsent::SessionEnds => vec![end],
            Unsent::Removed => vec![],
        }
    }
}

/// Start a task of `kind` and process, without running the core, the response `respond` returns
/// with CON set; then leave its confirm unsent with `unsent`. `respond` also returns, given the
/// error `unsent` fails a task with more to request with, the reply the requester gets and what the
/// application's diagnostics see. Nothing is sent
fn leave_confirm_unsent<F>(kind: Kind, unsent: Unsent, respond: F)
where
    F: FnOnce(&mut Started<'_>, TaskErrorDetail) -> (Vec<u8>, Reply, Vec<AssocInfoEvent>),
{
    named_case(format!("{unsent:?} {kind:?}"), || {
        let mut owner = owner();
        let mut started = start(&mut owner, kind);
        let (response, reply, events) = respond(&mut started, unsent.error());
        started
            .harness
            .process_response_without_running(&with_con(response));

        unsent.apply(&mut started.harness);
        assert_eq!(started.reply.take(), Some(reply));
        assert_eq!(started.harness.assoc_events.pop(), events);
        started.harness.expect_nothing_sent();
    });
}

// catches a session end or an association's removal that fails a task whose final response was
// processed, with only the confirm that response asked for unsent, with its own error: the task's
// requester would be led to retry what already ran, such as an OPERATE. And one that drops the
// task, settles it with another outcome than the response established, success or the error the
// response carried, or tells a removed association's application of a read, which ends only then. A
// read its handler aborted on a fragment that isn't the last is settled the same way, with the abort
#[test]
fn every_task_settles_with_its_final_responses_outcome_when_its_confirm_is_left_unsent() {
    for unsent in UNSENT {
        leave_confirm_unsent(Kind::Read, unsent, |started, _| {
            started.harness.read_events.set_action(ReadAction::Abort);
            // a first fragment that isn't the last
            let response = read_fragment(Sequence::new(0), true, false, true);
            let aborted = TaskErrorDetail::ReadAborted;
            (
                response,
                Kind::Read.failed(aborted),
                unsent.events(Kind::Read.failure_event(aborted)),
            )
        });
        for kind in KINDS {
            leave_confirm_unsent(kind, unsent, |started, _| {
                let (response, last) =
                    kind.final_response(&mut started.harness, &started.request, true);
                (
                    response,
                    kind.ok(),
                    unsent.events_of_ended(kind, kind.success_event(last)),
                )
            });
            leave_confirm_unsent(kind, unsent, |_, _| {
                let rejected = TaskErrorDetail::RejectedByIin2(REJECTED);
                let response = empty_response_custom_iin(Sequence::new(0), REJECTED);
                (
                    response,
                    kind.failed(rejected),
                    unsent.events_of_ended(kind, kind.failure_event(rejected)),
                )
            });
        }
        for kind in [Kind::DirectOperate, Kind::SelectBeforeOperate] {
            leave_confirm_unsent(kind, unsent, |started, _| {
                // the echo of the CROB, with the status, its last byte, NOT_SUPPORTED
                let mut response = echo(&started.request);
                *response.last_mut().unwrap() = CommandStatus::NotSupported.as_u8();
                let status = CommandResponseError::BadStatus(CommandStatus::NotSupported);
                (
                    response,
                    Reply::Command(Err(status.into())),
                    vec![kind.failure_event(TaskErrorDetail::OperationFailed)],
                )
            });
        }
    }
}

// catches a session end or an association's removal that settles a task with more to request,
// whose response's confirm it leaves unsent, as if that response had finished it: a read given
// only its first fragment would complete. And one that drops the task, or fails it with another
// error than the session's reason or the removal
#[test]
fn every_task_with_more_to_request_fails_when_its_confirm_is_left_unsent() {
    for unsent in UNSENT {
        for kind in [
            Kind::SelectBeforeOperate,
            Kind::TimeSync,
            Kind::ReadDirectory,
        ] {
            leave_confirm_unsent(kind, unsent, |started, err| {
                let response = kind.first_response(&started.request);
                (
                    response,
                    kind.failed(err),
                    unsent.events(kind.failure_event(err)),
                )
            });
        }
        leave_confirm_unsent(Kind::Read, unsent, |_, err| {
            // a first fragment that isn't the last
            let response = read_fragment(Sequence::new(0), true, false, true);
            (
                response,
                Kind::Read.failed(err),
                unsent.events(Kind::Read.failure_event(err)),
            )
        });
    }
}

// catches a link status check that is dropped, or completed, when the session ends or its association
// is removed while the confirm of an unsolicited response that arrived first is unsent: the check
// still waits for its reply
#[test]
fn a_link_check_fails_with_the_reason_that_leaves_an_unsolicited_confirm_unsent() {
    for unsent in UNSENT {
        named_case(format!("{unsent:?}"), || {
            let mut owner = owner();
            let mut harness = owner.begin();
            let check = harness.check_link_status();
            harness.expect_link_status_request();
            harness.process_response_without_running(&unsol_null(Sequence::new(0), false));
            assert_eq!(check.take(), None);

            unsent.apply(&mut harness);
            assert_eq!(check.take(), Some(Err(unsent.error().into())));
            harness.expect_nothing_sent();
        });
    }
}

// catches a session end that drops a task whose response, which asked for no confirm, was handled
// while its next request waits to be sent: its requester would never hear how it ended. And one
// that fails it with another error than the reason, or settles it as if that response had finished
// it. A confirm left unsent ahead of the next request is
// `every_task_with_more_to_request_fails_when_its_confirm_is_left_unsent`
#[test]
fn every_unfinished_task_fails_with_the_reason_its_session_ends_before_its_next_request() {
    for kind in [
        Kind::SelectBeforeOperate,
        Kind::TimeSync,
        Kind::ReadDirectory,
    ] {
        named_case(format!("{kind:?}"), || {
            let mut owner = owner();
            let mut started = start(&mut owner, kind);
            let response = kind.first_response(&started.request);
            started.harness.process_response_without_running(&response);

            started.harness.end_session(EndReason::Disabled);
            started.expect_failure(TaskErrorDetail::Disabled);
            started.harness.expect_nothing_sent();
        });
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
                let mut master = create_association(config);
                let mut harness = master.begin();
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
    let mut master = create_association_with_time(AssociationConfig::quiet(), TestTime::Fixed);
    let mut harness = master.begin();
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
                let mut owner = owner();
                let mut started = start(&mut owner, kind);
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
    let mut master = create_association_with_time(AssociationConfig::quiet(), TestTime::Fixed);
    let mut harness = master.begin();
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
    let mut owner = owner();
    let mut started = start(&mut owner, Kind::Read);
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

// catches a read that doesn't expect the next sequence after each fragment, takes a repeated
// fragment, reports an unsolicited response between fragments inside the read's callbacks, or
// reaches another association
#[test]
fn read_callbacks_and_sequence_numbers_follow_the_fragments_in_order() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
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

// catches a read that takes a later fragment with FIR
#[test]
fn read_fails_if_a_later_fragment_is_fir() {
    let mut owner = owner();
    let mut started = start(&mut owner, Kind::Read);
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
    let mut owner = owner();
    let mut started = start(&mut owner, Kind::Read);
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
    let mut owner = owner();
    let mut started = start(&mut owner, Kind::SelectBeforeOperate);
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
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();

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
            let result =
                harness.send_and_expect_empty_response(EmptyResponseFunction::Write, headers);
            let err = BadEncoding::Attribute(BadAttribute::Reserved(variation));
            assert_eq!(result.take(), Some(Err(err.into())));
            harness.expect_nothing_sent();
        });
    }
}

// catches a request for g0v0, which has no defined meaning, that is sent instead of rejected, as a
// read, as a write expecting an empty response, or as a poll
#[test]
fn reading_group0_var0_sends_nothing() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let g0v0 = Variation::Group0(0);
    let err: TaskError = BadEncoding::UndefinedVariation(g0v0).into();

    let read = harness.read(ReadRequest::new().add_all_objects(g0v0));
    assert_eq!(read.take(), Some(Err(err)));
    harness.expect_nothing_sent();

    let request = Request::new().add_all_objects(g0v0);
    let result = harness.send_and_expect_empty_response(EmptyResponseFunction::Write, request);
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
            AssocInfoEvent::TaskStart(TaskType::PeriodicPoll, FunctionCode::Read, Sequence::new(0)),
            AssocInfoEvent::TaskFailure(TaskType::PeriodicPoll, err),
        ]
    );
}

// catches a count or length too large for its field reported as a request too large for the
// transmit buffer, which no buffer size fixes, in a dead-band count or a file block's length; and
// a request too large for the buffer reported as anything else
#[test]
fn a_count_or_length_too_large_for_its_field_is_a_bad_encoding() {
    let overflow = TaskErrorDetail::from(BadEncoding::FieldOverflow);
    let large = master().tx_buffer_size(BufferSize::saturating(70_000));
    let mut owner = create_association_with_master(large, AssociationConfig::quiet());
    let mut harness = owner.begin();

    // 256 dead-bands, one more than their 8-bit count holds
    let dead_bands = (0..=u8::MAX).map(|index| (index, 100)).collect();
    let write = harness.write_dead_bands(vec![DeadBandHeader::group34_var1_u8(dead_bands)]);
    assert_eq!(write.take(), Some(Err(TaskError::from(overflow))));
    // with the handle and block number, a 65,536-byte object, one more than its 16-bit length holds
    let block = BlockNumber::default();
    let write = harness.write_file_block(FileHandle::new(HANDLE), block, vec![0; 65_528]);
    assert_eq!(write.take(), Some(Err(FileError::from(overflow))));
    harness.expect_nothing_sent();

    let mut owner = create_association(AssociationConfig::quiet());
    let mut harness = owner.begin();
    let dead_bands = (0..100).map(|index| (index, 100)).collect();
    let write = harness.write_dead_bands(vec![DeadBandHeader::group34_var1_u8(dead_bands)]);
    let too_long = TaskErrorDetail::WriteError;
    assert_eq!(write.take(), Some(Err(TaskError::from(too_long))));
    let write = harness.write_file_block(FileHandle::new(HANDLE), block, vec![0; 1000]);
    assert_eq!(write.take(), Some(Err(FileError::from(too_long))));
    harness.expect_nothing_sent();
}

// ---------- on dnp3's Tokio I/O loop ----------
