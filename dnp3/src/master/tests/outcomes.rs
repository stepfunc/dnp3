// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! How the Tokio driver ends a session, drains the handles' queue at shutdown, and fails a task
//! whose write fails, and how it adds and removes associations as the handles ask

use std::io::ErrorKind;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use tokio::task::JoinHandle;

use crate::app::{FunctionCode, Period, PermissionSet, Permissions, Shutdown, Variation};
use crate::link::LinkErrorMode;
use crate::master::messages::RequestMsg;
use crate::master::promise::Promise;
use crate::master::session::task::MasterRunner;
use crate::master::tests::harness::link::{
    endpoint, fragment, master_config, LinkHarness, OTHER, OUTSTATION,
};
use crate::master::tests::harness::requests::{
    analog_event, class_0, class_0_request, crob, empty_response, response, with_con,
};
use crate::master::tests::harness::{
    barrier, ended_by, AssocInfoEvent, AssocInfoEventQueue, Gate, ReadEventHandler, ReaderEvent,
    RecordingReader, TestApp, TestFileReader, TestTime,
};
use crate::master::{
    AssociationErrorKind, AssociationHandle, AuthKey, BlockNumber, Channel, CommandError,
    CommandMode, DeadBandHeader, FileCredentials, FileError, FileHandle, FileReadConfig,
    MasterChannel, MasterChannelConfig, MasterConfig, OpenFile, OpenFileRequest, OpenMode,
    PollErrorKind, ReadRequest, Request, TaskError, TaskErrorKind, TaskType, TimeSyncError,
    TimeSyncProcedure,
};
use crate::phys::PhysLayer;
use crate::util::channel::DEFAULT_QUEUE_SIZE;
use crate::util::lifecycle::{RunError, StopReason};
use crate::util::test_support::{poll_once, quiet, watchdog};
use dnp3_core::driver::{EndReason, IoFault};

/// Fragments that aren't valid responses: one too short for the IIN, and a solicited response with
/// the UNS bit
const MALFORMED: [&[u8]; 2] = [&[0xC0, 0x81, 0x00], &[0xD0, 0x81, 0x00, 0x00]];

const HANDLE: u32 = 0xDEADCAFE;

// The arguments of the file requests. Each request has its own path, and none of the arguments is
// a default, so a handle or driver that drops one, or replaces it with a constant, makes another
// request
const OPEN_PATH: &str = "open.txt";
const OPEN_AUTH_KEY: u32 = 0x01020304;
const OPEN_FILE_SIZE: u32 = 0x0A0B0C0D;
const OPEN_MAX_BLOCK_SIZE: u16 = 0x0E0F;
const INFO_PATH: &str = "info.txt";
const DIRECTORY_PATH: &str = "dir";

/// The kinds of task that wait for a response, as requested through the API
#[derive(Copy, Clone, Debug)]
enum Kind {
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
enum Reply {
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

/// The free-format header of one g70 object of `variation` and `size`
const fn g70(variation: u8, size: u8) -> [u8; 6] {
    [70, variation, 0x5B, 1, size, 0]
}

impl Kind {
    fn task_type(self) -> TaskType {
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
    fn function(self) -> FunctionCode {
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

    /// The objects of the first request, which has sequence 0, with every argument in place
    fn objects(self) -> Vec<u8> {
        match self {
            Kind::Read => vec![60, 1, 0x06],
            Kind::DirectOperate | Kind::SelectBeforeOperate => vec![
                12, 1, 0x28, 1, 0, 3, 0, // g12v1, a two-byte count of one, index 3
                0x03, 1, 0xE8, 0x03, 0, 0, 0xE8, 0x03, 0, 0, 0x00, // LATCH_ON, 1000 ms twice
            ],
            Kind::ColdRestart | Kind::TimeSync => vec![],
            // g20v0 for all objects
            Kind::EmptyResponse => vec![20, 0, 0x06],
            // g34v1 with a one-byte count and index: 100 at index 1
            Kind::DeadBands => vec![34, 1, 0x17, 1, 1, 100, 0],
            Kind::AuthFile => {
                let mut objects = g70(2, 20).to_vec();
                objects.extend([12, 0, 4, 0, 16, 0, 4, 0]); // offsets and sizes of the strings
                objects.extend([0; 4]); // auth key
                objects.extend(b"userpass");
                objects
            }
            Kind::OpenFile | Kind::ReadDirectory => {
                let (path, permissions, key, size, mode, block): (&str, u16, u32, u32, u16, u16) =
                    match self {
                        Kind::OpenFile => (
                            OPEN_PATH,
                            0x01FF,
                            OPEN_AUTH_KEY,
                            OPEN_FILE_SIZE,
                            3,
                            OPEN_MAX_BLOCK_SIZE,
                        ),
                        _ => (DIRECTORY_PATH, 0, 0, 0, 1, 300),
                    };
                let name_size = u8::try_from(path.len()).unwrap();
                let mut objects = g70(3, name_size.checked_add(26).unwrap()).to_vec();
                objects.extend([26, 0, name_size, 0]); // name offset and size
                objects.extend([0; 6]); // time of creation
                objects.extend(permissions.to_le_bytes());
                objects.extend(key.to_le_bytes());
                objects.extend(size.to_le_bytes());
                objects.extend(mode.to_le_bytes());
                objects.extend(block.to_le_bytes());
                objects.extend(b"SF"); // request ID
                objects.extend(path.as_bytes());
                objects
            }
            Kind::CloseFile => {
                let mut objects = g70(4, 13).to_vec();
                objects.extend(HANDLE.to_le_bytes());
                objects.extend([0; 6]); // size and block size
                objects.extend(b"SF");
                objects.push(0);
                objects
            }
            Kind::WriteFileBlock => {
                let mut objects = g70(5, 11).to_vec();
                objects.extend(HANDLE.to_le_bytes());
                objects.extend([2, 0, 0, 0x80]); // block 2, the last
                objects.extend([1, 2, 3]);
                objects
            }
            Kind::GetFileInfo => {
                let mut objects = g70(7, 28).to_vec();
                objects.extend([20, 0, 8, 0]); // name offset and size
                objects.extend([0; 14]); // type, size, time of creation and permissions
                objects.extend([0xFE, 0xCA]); // request ID
                objects.extend(INFO_PATH.as_bytes());
                objects
            }
        }
    }

    /// The first request, with sequence 0
    fn request(self) -> Vec<u8> {
        let mut request = vec![0xC0, self.function().as_u8()];
        request.extend(self.objects());
        request
    }

    /// The successful response to the first request, which has sequence 0
    fn first_response(self) -> Vec<u8> {
        let objects = match self {
            Kind::Read | Kind::EmptyResponse | Kind::DeadBands | Kind::TimeSync => vec![],
            Kind::DirectOperate | Kind::SelectBeforeOperate => self.objects(),
            // g52v1 with a count of one: 2 seconds
            Kind::ColdRestart => vec![52, 1, 0x07, 1, 0x02, 0x00],
            Kind::AuthFile => {
                let mut objects = g70(2, 12).to_vec();
                // no strings: zeros in their offsets and sizes
                objects.extend([0; 8]);
                objects.extend(42u32.to_le_bytes());
                objects
            }
            Kind::OpenFile | Kind::CloseFile | Kind::ReadDirectory => {
                let (size, block): (u32, u16) = match self {
                    Kind::OpenFile => (8, 512),
                    Kind::CloseFile => (0, 0),
                    _ => (0, 512),
                };
                let mut objects = g70(4, 13).to_vec();
                objects.extend(HANDLE.to_le_bytes());
                objects.extend(size.to_le_bytes());
                objects.extend(block.to_le_bytes());
                objects.extend([0, 0, 0]); // request ID and success
                objects
            }
            Kind::WriteFileBlock => {
                let mut objects = g70(6, 9).to_vec();
                objects.extend(HANDLE.to_le_bytes());
                objects.extend([2, 0, 0, 0x80]); // block 2, the last
                objects.push(0); // success
                objects
            }
            Kind::GetFileInfo => {
                let mut objects = g70(7, 25).to_vec();
                objects.extend([20, 0, 5, 0, 1, 0]); // name offset and size, a file
                objects.extend(1234u32.to_le_bytes());
                objects.extend([0x2E, 0x16, 0, 0, 0, 0]); // created at 5678
                objects.extend([0, 0, 0xFE, 0xCA]); // permissions and request ID
                objects.extend(b"f.txt");
                objects
            }
        };
        response(0xC0, [0, 0], &objects)
    }

    fn failed(self, err: TaskError) -> Reply {
        match self {
            Kind::Read => Reply::Read(Err(err)),
            Kind::DirectOperate | Kind::SelectBeforeOperate => Reply::Command(Err(err.into())),
            Kind::ColdRestart => Reply::Restart(Err(err)),
            Kind::EmptyResponse | Kind::DeadBands => Reply::Write(Err(err)),
            Kind::TimeSync => Reply::TimeSync(Err(err.into())),
            Kind::AuthFile => Reply::AuthKey(Err(err.into())),
            Kind::OpenFile => Reply::Open(Err(err.into())),
            Kind::CloseFile | Kind::WriteFileBlock => Reply::File(Err(err.into())),
            Kind::GetFileInfo => Reply::Info(Err(err.into())),
            Kind::ReadDirectory => Reply::Directory(Err(err.into())),
        }
    }

    fn start_event(self) -> AssocInfoEvent {
        AssocInfoEvent::TaskStart(self.task_type(), self.function(), 0)
    }

    fn failure_event(self, err: TaskError) -> AssocInfoEvent {
        AssocInfoEvent::TaskFailure(self.task_type(), err)
    }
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
    FileCredentials::new("user", "pass")
}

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
    FileReadConfig::default()
        .max_block_size(300)
        .max_file_size(100)
}

/// The error the requests and readers of a master that shuts down get
fn shutdown() -> TaskError {
    Shutdown::default().into()
}

/// A read response fragment with one analog input event
fn read_fragment(seq: u8, fir: bool, fin: bool, con: bool) -> Vec<u8> {
    let control = u8::from(fir) << 7 | u8::from(fin) << 6 | u8::from(con) << 5 | seq;
    response(control, [0, 0], &analog_event(0x01, 7))
}

// catches a failed confirm write that leaves the session running, or that the driver doesn't end
// the session with, which settles the task in progress: a DIRECT_OPERATE its response finished
// succeeds, and a SELECT_BEFORE_OPERATE fails with the I/O error. On the Tokio driver, which does
// the write; the core pins every kind's outcome. Also catches a handle or driver that drops an
// argument of any kind of request, or replaces it with a constant: the request must be the one the
// core harness sends
#[tokio::test(start_paused = true)]
async fn a_failed_confirm_write_ends_the_session_and_settles_the_task_in_progress() {
    watchdog(async {
        let err = IoFault::from(ErrorKind::BrokenPipe);
        for kind in KINDS {
            let (mut harness, _) = link_harness_with_fixed_time().await;
            let reply = kind.spawn(harness.association.clone());
            let request = harness.pop_request_to(OUTSTATION).await;
            assert_eq!(request, kind.request(), "{kind:?}");

            let response = with_con(kind.first_response());
            harness.io.read(&fragment(OUTSTATION, &response));
            harness.io.write_error(ErrorKind::BrokenPipe);

            let reply = reply.await.unwrap();
            assert_eq!(
                harness.session.await.unwrap().0,
                RunError::Io(err),
                "{kind:?}"
            );
            match kind {
                Kind::DirectOperate => assert_eq!(reply, Reply::Command(Ok(()))),
                Kind::SelectBeforeOperate => {
                    assert_eq!(reply, kind.failed(ended_by(EndReason::Io(err))));
                }
                _ => {}
            }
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
        let failed = Err(ended_by(EndReason::Io(err)));
        assert_eq!(running.await.unwrap(), failed);
        assert_eq!(queued.await, Ok(failed));
        assert_eq!(harness.session.await.unwrap().0, RunError::Io(err));
        assert_eq!(
            events.pop(),
            [
                Kind::Read.start_event(),
                Kind::Read.failure_event(ended_by(EndReason::Io(err)))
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
        harness.expect_request(0, &class_0_request(0)).await;
        harness.read(&fragment(OUTSTATION, MALFORMED[0])).await;
        // which error the core fails it with is the core's to check
        let failed = read.await.unwrap().map_err(|err| err.kind());
        assert_eq!(failed, Err(TaskErrorKind::BadResponse));

        let read = spawn_read(harness.association.clone(), class_0());
        harness.expect_request(1, &class_0_request(1)).await;
        harness
            .read(&fragment(OUTSTATION, &empty_response(1)))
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
                .add_association(endpoint(OUTSTATION), quiet(), TestApp::new())
                .await;
            assert_eq!(
                duplicate.err().map(|err| err.kind()),
                Some(AssociationErrorKind::DuplicateAddress)
            );

            let stale = harness.association.clone();
            if via_association {
                harness.association.clone().remove().await.unwrap();
            } else {
                harness
                    .master
                    .remove_association(endpoint(OUTSTATION))
                    .await
                    .unwrap();
            }
            assert_eq!(
                stale.read(class_0()).await.map_err(|err| err.kind()),
                Err(TaskErrorKind::AssociationRemoved),
                "{via_association}"
            );
            let poll = stale.add_poll(class_0(), Period::from_secs(1)).await;
            assert_eq!(
                poll.err().map(|err| err.kind()),
                Some(PollErrorKind::NoSuchAssociation),
                "{via_association}"
            );
        }
    })
    .await;
}

// catches a driver that refuses every request between sessions as if its association were there,
// or that drops the promise of a read with its own reader, or a file read's reader rather than telling it why the read can't start, which would
// report the master shutting down. On the Tokio driver, which takes the handles' requests between
// sessions
#[tokio::test(start_paused = true)]
async fn requests_between_sessions_are_refused_as_the_master_says() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let removed = harness
            .master
            .add_association(endpoint(OTHER), quiet(), TestApp::new())
            .await
            .unwrap();
        harness
            .master
            .remove_association(endpoint(OTHER))
            .await
            .unwrap();
        harness.master.disable();
        assert_eq!(harness.respawn().await, RunError::Stop(StopReason::Disable));

        let kind = |result: Result<(), TaskError>| result.map_err(|err| err.kind());
        assert_eq!(
            kind(harness.association.read(class_0()).await),
            Err(TaskErrorKind::NoConnection)
        );
        assert_eq!(
            kind(removed.read(class_0()).await),
            Err(TaskErrorKind::AssociationRemoved)
        );
        let read_with = harness
            .association
            .read_with(class_0(), ReadEventHandler::new())
            .await;
        assert_eq!(kind(read_with.map(drop)), Err(TaskErrorKind::NoConnection));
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
        // the reader of a known association's read is told there's no connection
        let refused = FileError::from(ended_by(EndReason::Disconnected));
        assert_eq!(reader.pop(), [ReaderEvent::Aborted(refused)]);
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

        assert_eq!(running.await, Ok(Err(shutdown().into())));
        assert_eq!(queued_command.await, Ok(Err(shutdown().into())));
        assert_eq!(queued_read.await, Ok(Err(shutdown())));
        assert_eq!(queued_link_status.await, Ok(Err(shutdown())));
        assert_eq!(reader.pop(), [ReaderEvent::Aborted(shutdown().into())]);
        assert_eq!(
            events.pop(),
            [
                AssocInfoEvent::TaskStart(TaskType::Command, FunctionCode::DirectOperate, 0),
                AssocInfoEvent::TaskFailure(TaskType::Command, shutdown()),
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
                Kind::Read.failure_event(shutdown())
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
            .add_association(endpoint(OTHER), quiet(), TestApp::new().gate(gate))
            .await
            .unwrap();

        let read = spawn_read(association, class_0());
        next_link_request(&mut harness, OTHER, 0, FunctionCode::Read).await;
        harness
            .read(&fragment(OTHER, &read_fragment(0, true, true, false)))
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
        master.enable();
        let mut task = MasterRunner::new(
            LinkErrorMode::Close,
            MasterChannelConfig::new(MasterConfig::new(endpoint(1))),
            rx,
        );
        // smaller than any request, so the first write stalls
        let (stream, _peer) = tokio::io::duplex(4);
        let phys = PhysLayer::duplex(stream);
        let run = tokio::spawn(async move {
            let err = task.run(phys, None).await;
            task.finish().await;
            err
        });

        let association = master
            .add_association(endpoint(OUTSTATION), quiet(), TestApp::new())
            .await
            .unwrap();
        let read = spawn_read(association, class_0());
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!run.is_finished());

        master.shutdown();
        assert_eq!(run.await.unwrap(), RunError::Stop(StopReason::Shutdown));
        assert_eq!(read.await.unwrap(), Err(shutdown()));
    })
    .await;
}

// catches a shutdown that leaves a request unfailed, or fails it with another error: the one still
// in the request queue, or the one already handed to its association
#[tokio::test(start_paused = true)]
async fn shutdown_fails_the_queued_requests_of_the_handles_and_the_associations() {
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
        let aborts: FileError = shutdown().into();
        let mut aborted = aborted.lock().unwrap().clone();
        aborted.sort_by_key(|(tag, _)| *tag);
        assert_eq!(aborted, [('a', aborts), ('q', aborts)]);
        assert_eq!(running.await.unwrap(), Err(shutdown()));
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
        let mut read = pin!(association.read_directory("dir", FileReadConfig::default(), None));
        // queued, and waiting for its reply: still in the request queue when the shutdown is seen
        assert!(poll_once(read.as_mut()).is_pending());
        harness.master.shutdown();

        assert_eq!(
            harness.session.await.unwrap().0,
            RunError::Stop(StopReason::Shutdown)
        );
        let entries = read.await.map(|entries| entries.len());
        assert_eq!(entries, Err(shutdown().into()));
    })
    .await;
}

// catches a handle call that waits for its reply alone: a request that outlives its task's queue,
// as one published after a runtime teardown dropped the queue without a drain does
// (tokio-rs/tokio#7714), keeps its reply sender alive, so that call would never return
#[tokio::test]
async fn a_request_that_outlives_the_queue_fails_its_call_with_shutdown() {
    let (channel, mut receiver) = Channel::<TestApp>::create(DEFAULT_QUEUE_SIZE);
    let association = AssociationHandle::new(endpoint(OUTSTATION), channel);
    let mut read = pin!(association.read(class_0()));
    assert!(poll_once(read.as_mut()).is_pending());
    // held, so dropping the receiver doesn't drop it, as nothing drops the stranded request
    let _stranded = receiver.take_ready().await.unwrap();
    drop(receiver);

    assert_eq!(poll_once(read.as_mut()), Poll::Ready(Err(shutdown())));
}

// catches a session that goes on to the next task after a request that can't be formatted without
// looking for a shutdown: the second read, queued with the first, would start after the callback
// that reported the first one's failure requested shutdown
#[tokio::test(start_paused = true)]
async fn a_shutdown_requested_as_a_request_fails_to_format_starts_no_other_task() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let app = TestApp::new().shutdown_on_failure(harness.master.clone());
        let mut events = app.assoc_events();
        let other = harness
            .master
            .add_association(endpoint(OTHER), quiet(), app)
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
            .read(&fragment(OUTSTATION, &empty_response(0)))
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
                0
            )]
        );
    })
    .await;
}

// catches a run that ignores a shutdown the failed task's callback requested as the connection
// failed, so the connection would report a disconnect and wait to reconnect before shutting down;
// and a session that fails the queued read as shut down, not for the connection's failure, which
// ended the session before the shutdown was requested
#[tokio::test(start_paused = true)]
async fn a_shutdown_requested_as_the_connection_fails_stops_after_the_session_ends() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let app = TestApp::new().shutdown_on_failure(harness.master.clone());
        let other = harness
            .master
            .add_association(endpoint(OTHER), quiet(), app)
            .await
            .unwrap();
        let _poll = other
            .add_poll(class_0(), Period::from_secs(1))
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
        assert_eq!(
            queued.await.unwrap().map_err(|err| err.kind()),
            Err(TaskErrorKind::NoConnection)
        );
    })
    .await;
}

// catches a run that reports a shutdown, which the failed task's callback requested as a disable
// ended the session, in place of the disable that stopped it: the channel's listener would never
// hear `Disabled`
#[tokio::test(start_paused = true)]
async fn a_shutdown_requested_as_a_disable_ends_the_session_leaves_the_disable_reported() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let app = TestApp::new().shutdown_on_failure(harness.master.clone());
        let other = harness
            .master
            .add_association(endpoint(OTHER), quiet(), app)
            .await
            .unwrap();
        let read = spawn_read(other, class_0());
        next_link_request(&mut harness, OTHER, 0, FunctionCode::Read).await;

        harness.master.disable();
        assert_eq!(
            harness.session.await.unwrap().0,
            RunError::Stop(StopReason::Disable)
        );
        assert_eq!(
            read.await.unwrap().map_err(|err| err.kind()),
            Err(TaskErrorKind::NoConnection)
        );
    })
    .await;
}

// catches a session that schedules after a response timeout without looking for a shutdown: the
// scheduler would ask for the time to prepare the queued time sync after the callback that
// reported the read's timeout requested shutdown
#[tokio::test(start_paused = true)]
async fn a_shutdown_requested_as_a_response_times_out_runs_no_scheduler_callback() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let time_requests = Arc::new(AtomicUsize::new(0));
        let app = TestApp::new()
            .time(TestTime::None(time_requests.clone()))
            .shutdown_on_failure(harness.master.clone());
        let association = harness
            .master
            .add_association(endpoint(OTHER), quiet(), app)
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
            read.await.unwrap().map_err(|err| err.kind()),
            Err(TaskErrorKind::ResponseTimeout)
        );
        assert_eq!(sync.await.unwrap(), Err(shutdown().into()));
        assert_eq!(time_requests.load(Ordering::SeqCst), 0);
    })
    .await;
}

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
    destination: u16,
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
                            OpenFileRequest::new(OPEN_PATH, OpenMode::Append)
                                .auth_key(AuthKey::new(OPEN_AUTH_KEY))
                                .permissions(open_permissions())
                                .file_size(OPEN_FILE_SIZE)
                                .max_block_size(OPEN_MAX_BLOCK_SIZE),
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
}

// catches a handle that sends a request expecting an empty response with a function code whose
// response isn't empty, such as a READ, whose response the task would then reject
#[tokio::test(start_paused = true)]
async fn an_empty_response_request_with_another_function_fails_without_sending_it() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        for function in [FunctionCode::Read, FunctionCode::ColdRestart] {
            let result = harness
                .association
                .send_and_expect_empty_response(function, Request::new())
                .await;
            assert_eq!(
                result.map_err(|err| err.kind()),
                Err(TaskErrorKind::BadEncoding),
                "{function:?}"
            );
        }
        harness.expect_silence_for(Duration::from_secs(1)).await;
    })
    .await;
}
