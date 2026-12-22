// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! File and directory reads: the requests, how each response or interruption ends the transfer,
//! what the reader is told, and how the CLOSE that cleans up decides the task. A reader holding a
//! block, and a read requested once the master stopped, are tested over dnp3's Tokio I/O loop

use crate::master::FileAction;
use crate::master::FileCredentials;
use crate::master::FileError;
use crate::master::FileReadConfig;
use crate::master::TaskError;
use crate::master::TaskType;
use crate::util::test_support::named_case;
use core::time::Duration;

use crate::app::{FileStatus, FunctionCode, Iin, Iin1, Iin2, ObjectParseError, Sequence};
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::session::core_harness::MasterHarness;
use crate::master::tasks::file::directory::DirectoryResult;
use crate::master::test_fixtures::Slot;
use crate::master::tests::file::{ReaderEvent, RecordingReader};
use crate::master::tests::harness::requests::{
    close_file_request, credentials, empty_response, empty_response_custom_iin, open_file_request,
    read_file_block_request, OpenFields, AUTH_REQUEST,
};
use crate::util::end::EndReason;

const HANDLE: u32 = 0xDEADCAFE;

fn read_config() -> FileReadConfig {
    FileReadConfig {
        max_block_size: 256,
        max_file_size: Some(8),
    }
}

fn start_read(
    harness: &mut MasterHarness,
    config: FileReadConfig,
    credentials: Option<FileCredentials>,
) -> RecordingReader {
    let reader = RecordingReader::default();
    harness
        .read_file("f.txt", config, reader.clone().into(), credentials)
        .unwrap();
    reader
}

/// Start a directory read with the name and limits of a file read, so that it sends the same
/// requests
fn start_directory_read(
    harness: &mut MasterHarness,
    config: FileReadConfig,
    credentials: Option<FileCredentials>,
) -> Slot<DirectoryResult> {
    harness.read_directory("f.txt", config, credentials)
}

/// The number of entries a directory read returned, or its error
fn entries(reply: &Slot<DirectoryResult>) -> Option<Result<usize, FileError>> {
    reply.take().map(|x| x.map(|entries| entries.len()))
}

/// The request to open "f.txt" to read with blocks of up to 256 bytes
fn open_request(seq: u8, auth_key: u32) -> Vec<u8> {
    let open = OpenFields {
        auth_key,
        file_size: 0,
        mode: 1,
        max_block_size: 256,
        permissions: 0,
    };
    open_file_request(seq, "f.txt", open)
}

fn read_request(seq: u8, block: u32) -> Vec<u8> {
    read_file_block_request(seq, HANDLE, block)
}

fn open_response(seq: u8, status: FileStatus) -> Vec<u8> {
    super::file_status_response(seq, HANDLE, 8, 128, status)
}

/// Why [`unparseable_response`] doesn't parse
const UNPARSEABLE: ObjectParseError = ObjectParseError::UnknownGroupVariation(70, 99);

/// A response whose object header is a variation of g70 that doesn't exist
fn unparseable_response(seq: u8) -> Vec<u8> {
    let mut response = empty_response(Sequence::new(seq));
    response.extend_from_slice(&[70, 99]);
    response
}

/// Open without credentials and expect the READ of block 0
fn open(harness: &mut MasterHarness) {
    harness.expect_write_and_respond(&open_request(0, 0), &open_response(0, FileStatus::Success));
    harness.expect_write(&read_request(1, 0));
}

/// [`open`], and check that the reader was told the file size
fn open_file(harness: &mut MasterHarness, reader: &RecordingReader) {
    open(harness);
    assert_eq!(reader.pop(), [ReaderEvent::Opened(8)]);
}

/// Open without credentials, read a single last block holding `data`, and expect the CLOSE
fn read_to_close(harness: &mut MasterHarness, reader: &RecordingReader, data: &[u8]) {
    open_file(harness, reader);
    harness.process_response(&super::file_transport_response(
        1,
        HANDLE,
        super::last_block(0),
        data,
    ));
    assert_eq!(
        reader.pop(),
        [ReaderEvent::Block(0, data.to_vec()), ReaderEvent::Completed]
    );
    harness.expect_write(&close_file_request(0xC2, HANDLE));
}

/// How a read task ends, as the application's diagnostics see it: on success, the sequence of
/// its last request
type Outcome = Result<u8, TaskError>;

/// Check that the read task, whose first request had function code `first`, ended with `outcome`
fn expect_outcome(harness: &mut MasterHarness, first: FunctionCode, outcome: Outcome) {
    assert_eq!(
        harness.assoc_events.pop(),
        super::task_events(TaskType::FileRead, first, outcome)
    );
}

/// The outcome of a read failed by a response that doesn't validate
fn unexpected() -> Outcome {
    Err(TaskErrorDetail::UnexpectedResponseHeaders.into())
}

/// The outcome of a read the outstation refused with a status
fn operation_failed() -> Outcome {
    Err(TaskErrorDetail::OperationFailed.into())
}

/// The outcome of a read failed by a response that doesn't parse
fn unparseable() -> Outcome {
    Err(UNPARSEABLE.into())
}

// catches a transfer that drops or reorders the AUTHENTICATE, OPEN, READ and CLOSE requests or
// their sequence numbers, or tells the reader anything after the CLOSE; and a one-byte block that
// isn't the last rejected as if it were empty
#[test]
fn full_transfer_with_credentials() {
    let mut master = super::quiet_association();
    let mut harness = master.begin();
    let reader = start_read(&mut harness, read_config(), Some(credentials()));

    harness.expect_write_and_respond(AUTH_REQUEST, &super::auth_response(0, 7));

    harness.expect_write_and_respond(&open_request(1, 7), &open_response(1, FileStatus::Success));
    assert_eq!(reader.pop(), [ReaderEvent::Opened(8)]);

    harness.expect_write_and_respond(
        &read_request(2, 0),
        &super::file_transport_response(2, HANDLE, 0, b"a"),
    );
    assert_eq!(reader.pop(), [ReaderEvent::Block(0, b"a".to_vec())]);

    harness.expect_write_and_respond(
        &read_request(3, 1),
        &super::file_transport_response(3, HANDLE, super::last_block(1), b"bcdefgh"),
    );
    assert_eq!(
        reader.pop(),
        [
            ReaderEvent::Block(1, b"bcdefgh".to_vec()),
            ReaderEvent::Completed
        ]
    );

    harness.expect_write_and_respond(
        &close_file_request(0xC4, HANDLE),
        &super::file_status_response(4, HANDLE, 0, 0, FileStatus::Success),
    );
    assert_eq!(reader.pop(), []);
    expect_outcome(&mut harness, FunctionCode::AuthenticateFile, Ok(4));
}

/// An AUTHENTICATE or OPEN response that fails a read before the file is open, so nothing is closed
#[derive(Copy, Clone, Debug)]
enum OpenFailure {
    /// AUTHENTICATE returns auth key 0
    NoPermission,
    /// AUTHENTICATE is answered with a g70v4
    AuthVariation,
    /// OPEN returns an unsuccessful status
    OpenStatus,
    /// OPEN is answered with a g70v2
    OpenVariation,
    /// OPEN is answered without an object header
    NoObjectHeader,
    /// AUTHENTICATE is answered with an object header that doesn't parse
    AuthUnparseable,
    /// OPEN is answered with an object header that doesn't parse
    OpenUnparseable,
}

const OPEN_FAILURES: [OpenFailure; 7] = [
    OpenFailure::NoPermission,
    OpenFailure::AuthVariation,
    OpenFailure::OpenStatus,
    OpenFailure::OpenVariation,
    OpenFailure::NoObjectHeader,
    OpenFailure::AuthUnparseable,
    OpenFailure::OpenUnparseable,
];

impl OpenFailure {
    fn credentials(self) -> Option<FileCredentials> {
        match self {
            Self::NoPermission | Self::AuthVariation | Self::AuthUnparseable => Some(credentials()),
            Self::OpenStatus
            | Self::OpenVariation
            | Self::NoObjectHeader
            | Self::OpenUnparseable => None,
        }
    }

    /// The function code of the first request
    fn first(self) -> FunctionCode {
        match self.credentials() {
            Some(_) => FunctionCode::AuthenticateFile,
            None => FunctionCode::OpenFile,
        }
    }

    fn error(self) -> FileError {
        match self {
            Self::NoPermission => FileErrorDetail::NoPermission.into(),
            Self::AuthVariation | Self::OpenVariation | Self::NoObjectHeader => {
                TaskErrorDetail::UnexpectedResponseHeaders.into()
            }
            Self::OpenStatus => FileErrorDetail::BadStatus(FileStatus::FileNotFound).into(),
            Self::AuthUnparseable | Self::OpenUnparseable => UNPARSEABLE.into(),
        }
    }

    /// How the application's diagnostics see the task end
    fn outcome(self) -> Outcome {
        match self {
            Self::NoPermission | Self::OpenStatus => operation_failed(),
            Self::AuthVariation | Self::OpenVariation | Self::NoObjectHeader => unexpected(),
            Self::AuthUnparseable | Self::OpenUnparseable => unparseable(),
        }
    }

    /// Expect the first request, and answer it so that the read fails
    fn answer(self, harness: &mut MasterHarness) {
        let (request, response) = match self {
            Self::NoPermission => (AUTH_REQUEST.to_vec(), super::auth_response(0, 0)),
            Self::AuthVariation => (AUTH_REQUEST.to_vec(), open_response(0, FileStatus::Success)),
            Self::OpenStatus => (
                open_request(0, 0),
                open_response(0, FileStatus::FileNotFound),
            ),
            Self::OpenVariation => (open_request(0, 0), super::auth_response(0, 7)),
            Self::NoObjectHeader => (open_request(0, 0), empty_response(Sequence::new(0))),
            Self::AuthUnparseable => (AUTH_REQUEST.to_vec(), unparseable_response(0)),
            Self::OpenUnparseable => (open_request(0, 0), unparseable_response(0)),
        };
        harness.expect_write_and_respond(&request, &response);
    }
}

// catches a read that fails before the file is open without telling the reader, telling it twice,
// or sending a CLOSE for a file that was never opened
#[test]
fn open_failures_abort_the_reader_and_fail_the_task_without_a_close() {
    for failure in OPEN_FAILURES {
        named_case(format!("{failure:?}"), || {
            let mut master = super::quiet_association();
            let mut harness = master.begin();
            let reader = start_read(&mut harness, read_config(), failure.credentials());
            failure.answer(&mut harness);
            expect_outcome(&mut harness, failure.first(), failure.outcome());
            assert_eq!(reader.pop(), [ReaderEvent::Aborted(failure.error())]);
        });
    }
}

/// A READ response that ends the transfer early, after which the master closes the file
#[derive(Copy, Clone, Debug)]
enum Ending {
    /// READ is answered with a g70v4
    BlockVariation,
    /// READ returns a block other than the one requested, which is also empty and not the last, so
    /// that it breaks the size rule too
    BlockNumber,
    /// READ returns a last block longer than the block size requested at OPEN
    BlockTooLong,
    /// READ returns an empty block that isn't the last
    EmptyBlock,
    /// READ returns the requested block of a file handle other than the one opened, which is also
    /// empty and not the last, so that it breaks the size rule too
    Handle,
    /// READ is answered with this status for this handle, which isn't the one opened, and for an
    /// error status isn't 0 either
    StatusHandle(FileStatus, u32),
    /// READ is answered with a success status, which isn't an answer to a READ
    StatusSuccess,
    /// READ is answered without an object header
    NoObjectHeader,
    /// READ is answered with an object header that doesn't parse
    Unparseable,
    /// a block that isn't the last exceeds the configured maximum file size
    MaxFileSize,
    /// the last block exceeds the configured maximum file size
    MaxFileSizeOnLastBlock,
    /// the reader aborts a block that isn't the last
    ReaderAbort,
    /// the reader aborts the last block
    ReaderAbortOnLastBlock,
}

const ENDINGS: [Ending; 15] = [
    Ending::BlockVariation,
    Ending::BlockNumber,
    Ending::BlockTooLong,
    Ending::EmptyBlock,
    Ending::Handle,
    Ending::StatusHandle(FileStatus::Success, 0),
    Ending::StatusHandle(FileStatus::Success, HANDLE + 1),
    Ending::StatusHandle(FileStatus::Fatal, HANDLE + 1),
    Ending::StatusSuccess,
    Ending::NoObjectHeader,
    Ending::Unparseable,
    Ending::MaxFileSize,
    Ending::MaxFileSizeOnLastBlock,
    Ending::ReaderAbort,
    Ending::ReaderAbortOnLastBlock,
];

/// An ending by the outstation and one by the master, to end a read before its CLOSE fails
const CLEANUP_ENDINGS: [Ending; 2] = [Ending::BlockNumber, Ending::MaxFileSize];

impl Ending {
    fn config(self) -> FileReadConfig {
        match self {
            Self::MaxFileSize | Self::MaxFileSizeOnLastBlock => FileReadConfig {
                max_block_size: 256,
                max_file_size: Some(3),
            },
            Self::BlockVariation
            | Self::BlockNumber
            | Self::BlockTooLong
            | Self::EmptyBlock
            | Self::Handle
            | Self::StatusHandle(..)
            | Self::StatusSuccess
            | Self::NoObjectHeader
            | Self::Unparseable
            | Self::ReaderAbort
            | Self::ReaderAbortOnLastBlock => read_config(),
        }
    }

    fn reader_aborts(self) -> bool {
        match self {
            Self::ReaderAbort | Self::ReaderAbortOnLastBlock => true,
            Self::BlockVariation
            | Self::BlockNumber
            | Self::BlockTooLong
            | Self::EmptyBlock
            | Self::Handle
            | Self::StatusHandle(..)
            | Self::StatusSuccess
            | Self::NoObjectHeader
            | Self::Unparseable
            | Self::MaxFileSize
            | Self::MaxFileSizeOnLastBlock => false,
        }
    }

    /// How the task ends when its CLOSE ends it with `closed`: an outstation that ended the
    /// transfer fails the task, while the master ending it leaves the outcome to the CLOSE
    fn outcome(self, closed: Outcome) -> Outcome {
        match self {
            Self::MaxFileSize
            | Self::MaxFileSizeOnLastBlock
            | Self::ReaderAbort
            | Self::ReaderAbortOnLastBlock => closed,
            Self::BlockVariation
            | Self::BlockNumber
            | Self::BlockTooLong
            | Self::EmptyBlock
            | Self::Handle
            | Self::StatusHandle(..)
            | Self::StatusSuccess
            | Self::NoObjectHeader => unexpected(),
            Self::Unparseable => unparseable(),
        }
    }

    fn response(self) -> Vec<u8> {
        match self {
            Self::BlockVariation => open_response(1, FileStatus::Success),
            Self::BlockNumber => super::file_transport_response(1, HANDLE, 1, b""),
            Self::BlockTooLong => {
                super::file_transport_response(1, HANDLE, super::last_block(0), &[0; 257])
            }
            Self::EmptyBlock => super::file_transport_response(1, HANDLE, 0, b""),
            Self::Handle => super::file_transport_response(1, HANDLE + 1, 0, b""),
            Self::StatusHandle(status, handle) => {
                super::file_transport_status_response(1, handle, 0, status)
            }
            Self::StatusSuccess => {
                super::file_transport_status_response(1, HANDLE, 0, FileStatus::Success)
            }
            Self::NoObjectHeader => empty_response(Sequence::new(1)),
            Self::Unparseable => unparseable_response(1),
            Self::MaxFileSize | Self::ReaderAbort => {
                super::file_transport_response(1, HANDLE, 0, b"data")
            }
            Self::MaxFileSizeOnLastBlock | Self::ReaderAbortOnLastBlock => {
                super::file_transport_response(1, HANDLE, super::last_block(0), b"data")
            }
        }
    }

    /// The error that ends the transfer
    fn error(self) -> FileError {
        match self {
            Self::BlockVariation | Self::StatusSuccess | Self::NoObjectHeader => {
                TaskErrorDetail::UnexpectedResponseHeaders.into()
            }
            Self::BlockNumber => FileErrorDetail::BadBlockNum.into(),
            Self::BlockTooLong | Self::EmptyBlock => FileErrorDetail::BadBlockSize.into(),
            Self::Handle | Self::StatusHandle(..) => FileErrorDetail::WrongHandle.into(),
            Self::Unparseable => UNPARSEABLE.into(),
            Self::MaxFileSize | Self::MaxFileSizeOnLastBlock => {
                FileErrorDetail::MaxLengthExceeded.into()
            }
            Self::ReaderAbort | Self::ReaderAbortOnLastBlock => FileErrorDetail::AbortByUser.into(),
        }
    }

    /// What the reader is told after it opened the file, all before the CLOSE
    fn events(self) -> Vec<ReaderEvent> {
        let aborted = ReaderEvent::Aborted(self.error());
        if self.reader_aborts() {
            vec![ReaderEvent::Block(0, b"data".to_vec()), aborted]
        } else {
            vec![aborted]
        }
    }
}

fn close_success(seq: u8) -> Vec<u8> {
    super::file_status_response(seq, HANDLE, 0, 0, FileStatus::Success)
}

/// Every CLOSE response, named, with how it ends a task that it decides: success, and the
/// responses that fail validation or don't parse
fn close_responses(seq: u8) -> [(&'static str, Vec<u8>, Outcome); 6] {
    [
        ("close succeeds", close_success(seq), Ok(seq)),
        (
            "close with a bad status",
            super::file_status_response(seq, HANDLE, 0, 0, FileStatus::InvalidHandle),
            operation_failed(),
        ),
        (
            "close of the wrong handle",
            super::file_status_response(seq, HANDLE + 1, 0, 0, FileStatus::Success),
            unexpected(),
        ),
        (
            "close with the wrong variation",
            super::file_transport_response(seq, HANDLE, 0, b""),
            unexpected(),
        ),
        (
            "close without an object header",
            empty_response(Sequence::new(seq)),
            unexpected(),
        ),
        (
            "close that doesn't parse",
            unparseable_response(seq),
            unparseable(),
        ),
    ]
}

/// Start a read and end it early with `ending`, and check that the reader is told once and before
/// the master closes the file
fn end_file_read(harness: &mut MasterHarness, ending: Ending) -> RecordingReader {
    let reader = start_read(harness, ending.config(), None);
    open_file(harness, &reader);
    if ending.reader_aborts() {
        reader.set_action(FileAction::Abort);
    }
    harness.process_response(&ending.response());
    harness.expect_write(&close_file_request(0xC2, HANDLE));
    assert_eq!(reader.pop(), ending.events());
    reader
}

// catches a transfer ended early that doesn't close the file, tells the reader again once the CLOSE
// is answered, or lets the CLOSE decide a task the outstation already failed; a block too long or
// empty that's accepted, given to the reader before it's checked, or left to the CLOSE to decide;
// and a block's size checked before its handle or its number
#[test]
fn early_end_closes_the_file_without_another_callback() {
    for ending in ENDINGS {
        for (name, close, closed) in close_responses(2) {
            named_case(format!("{ending:?} {name}"), || {
                let mut master = super::quiet_association();
                let mut harness = master.begin();
                let reader = end_file_read(&mut harness, ending);
                harness.process_response(&close);
                expect_outcome(&mut harness, FunctionCode::OpenFile, ending.outcome(closed));
                assert_eq!(reader.pop(), []);
            });
        }
    }
}

// catches a reader that aborts on being told the file size whose file is left open, or that's told
// again once the CLOSE is answered
#[test]
fn reader_abort_on_open_closes_the_file_without_another_callback() {
    for (name, close, closed) in close_responses(1) {
        named_case(name, || {
            let mut master = super::quiet_association();
            let mut harness = master.begin();
            let reader = start_read(&mut harness, read_config(), None);
            reader.set_action(FileAction::Abort);
            harness.expect_write_and_respond(
                &open_request(0, 0),
                &open_response(0, FileStatus::Success),
            );
            harness.expect_write(&close_file_request(0xC1, HANDLE));
            assert_eq!(
                reader.pop(),
                [
                    ReaderEvent::Opened(8),
                    ReaderEvent::Aborted(FileErrorDetail::AbortByUser.into())
                ]
            );
            harness.process_response(&close);
            expect_outcome(&mut harness, FunctionCode::OpenFile, closed);
            assert_eq!(reader.pop(), []);
        });
    }
}

// catches a CLOSE after a complete transfer whose outcome is ignored, or reported to the reader
#[test]
fn close_after_the_last_block_decides_the_task_and_never_reaches_the_reader() {
    for (name, close, closed) in close_responses(2) {
        named_case(name, || {
            let mut master = super::quiet_association();
            let mut harness = master.begin();
            let reader = start_read(&mut harness, read_config(), None);
            read_to_close(&mut harness, &reader, b"data");
            harness.process_response(&close);
            expect_outcome(&mut harness, FunctionCode::OpenFile, closed);
            assert_eq!(reader.pop(), []);
        });
    }
}

// catches an empty block rejected even when it's the last, as the only block of an empty file, or
// the last-block bit taken from the block the master requested instead of the one received
#[test]
fn an_empty_last_block_completes_the_read() {
    let mut master = super::quiet_association();
    let mut harness = master.begin();
    let reader = start_read(&mut harness, read_config(), None);
    read_to_close(&mut harness, &reader, b"");
}

// catches a block of exactly the requested size rejected, the smaller block size the outstation
// returned at OPEN enforced, or a block's size checked only for the first block or only once it
// exceeds the file size limit
#[test]
fn a_block_longer_than_requested_after_a_full_block_ends_the_transfer() {
    let mut master = super::quiet_association();
    let mut harness = master.begin();
    let config = FileReadConfig {
        max_block_size: 256,
        max_file_size: None,
    };
    let reader = start_read(&mut harness, config, None);
    // the OPEN response returns a block size of 128
    open_file(&mut harness, &reader);

    harness.process_response(&super::file_transport_response(1, HANDLE, 0, &[1; 256]));
    assert_eq!(reader.pop(), [ReaderEvent::Block(0, vec![1; 256])]);
    harness.expect_write(&read_request(2, 1));

    harness.process_response(&super::file_transport_response(2, HANDLE, 1, &[2; 257]));
    assert_eq!(
        reader.pop(),
        [ReaderEvent::Aborted(FileErrorDetail::BadBlockSize.into())]
    );
    harness.expect_write_and_respond(&close_file_request(0xC3, HANDLE), &close_success(3));
    expect_outcome(&mut harness, FunctionCode::OpenFile, unexpected());
    assert_eq!(reader.pop(), []);
    harness.expect_nothing_sent();
}

/// Error statuses an outstation answers a READ of block 0 with, and the handle and block number
/// each reports
const STATUS_ERRORS: [(FileStatus, u32, u32); 4] = [
    // the block the outstation expected
    (FileStatus::BlockSeq, HANDLE, 1),
    // not a status the standard lists for READ
    (FileStatus::HandleExpired, HANDLE, 0),
    // unassigned, with a block number unrelated to the request
    (FileStatus::Other(10), HANDLE, 7),
    // the handle reserved for an invalid one, with a block number unrelated to the request
    (FileStatus::Fatal, 0, 7),
];

// catches an error status lost behind a generic error, a CLOSE of the file the outstation already
// closed, a status rejected for its block number or for handle 0, or one reported only if the
// standard lists it for READ
#[test]
fn error_status_ends_the_read_with_the_status_without_a_close() {
    for (status, handle, block) in STATUS_ERRORS {
        named_case(format!("{status:?}"), || {
            let response = super::file_transport_status_response(1, handle, block, status);
            let error: FileError = FileErrorDetail::BadStatus(status).into();

            let mut master = super::quiet_association();
            let mut harness = master.begin();
            let reader = start_read(&mut harness, read_config(), None);
            open_file(&mut harness, &reader);
            harness.process_response(&response);
            assert_eq!(reader.pop(), [ReaderEvent::Aborted(error)]);
            expect_outcome(&mut harness, FunctionCode::OpenFile, operation_failed());
            harness.expect_nothing_sent();

            let mut master = super::quiet_association();
            let mut harness = master.begin();
            let reply = start_directory_read(&mut harness, read_config(), None);
            open(&mut harness);
            harness.process_response(&response);
            assert_eq!(entries(&reply), Some(Err(error)));
            harness.expect_nothing_sent();
        });
    }
}

/// The request a file read waits on when something other than its response ends it
#[derive(Copy, Clone, Debug)]
enum Waiting {
    /// the READ of block 0
    Read,
    /// the CLOSE after the transfer ended this way
    Close(Ending),
}

/// What ends a request other than its response
#[derive(Copy, Clone, Debug)]
enum Interruption {
    Timeout,
    RejectedByIin2,
    /// a fragment from the outstation that isn't a valid response
    Malformed(&'static [u8]),
    /// the session ends, as the I/O loop ends it when communication is disabled or the master
    /// shuts down
    SessionEnds(EndReason),
}

const INTERRUPTIONS: [Interruption; 6] = [
    Interruption::Timeout,
    Interruption::RejectedByIin2,
    // too short for the IIN
    Interruption::Malformed(&[0xC0, 0x81, 0x00]),
    // a solicited response with the UNS bit
    Interruption::Malformed(&[0xD0, 0x81, 0x00, 0x00]),
    Interruption::SessionEnds(EndReason::Disabled),
    Interruption::SessionEnds(EndReason::Shutdown),
];

// catches an interrupted read that doesn't tell the reader, tells it twice, tells it again when the
// CLOSE is interrupted, or sends a CLOSE after the interruption
#[test]
fn interrupted_file_read_fails_the_task_and_tells_the_reader_once_without_a_close() {
    const REJECTED: Iin = Iin::new(Iin1::new(0x00), Iin2::NO_FUNC_CODE_SUPPORT);
    let waits = [Waiting::Read]
        .into_iter()
        .chain(CLEANUP_ENDINGS.map(Waiting::Close));
    for waiting in waits {
        for interruption in INTERRUPTIONS {
            named_case(format!("{waiting:?} {interruption:?}"), || {
                let mut master = super::quiet_association();
                let mut harness = master.begin();
                let (reader, seq) = match waiting {
                    Waiting::Read => {
                        let reader = start_read(&mut harness, read_config(), None);
                        open_file(&mut harness, &reader);
                        (reader, 1)
                    }
                    Waiting::Close(ending) => (end_file_read(&mut harness, ending), 2),
                };
                let err = match interruption {
                    Interruption::Timeout => {
                        harness.advance(Duration::from_millis(999));
                        assert_eq!(reader.pop(), []);
                        harness.advance(Duration::from_millis(1));
                        TaskErrorDetail::ResponseTimeout
                    }
                    Interruption::RejectedByIin2 => {
                        harness.process_response(&empty_response_custom_iin(
                            Sequence::new(seq),
                            REJECTED,
                        ));
                        TaskErrorDetail::RejectedByIin2(REJECTED)
                    }
                    Interruption::Malformed(fragment) => {
                        harness.process_response(fragment);
                        TaskErrorDetail::MalformedHeader
                    }
                    Interruption::SessionEnds(reason) => {
                        harness.end_session(reason);
                        reason.into()
                    }
                };
                expect_outcome(&mut harness, FunctionCode::OpenFile, Err(err.into()));
                let told = match waiting {
                    Waiting::Read => vec![ReaderEvent::Aborted(err.into())],
                    Waiting::Close(_) => vec![],
                };
                assert_eq!(reader.pop(), told);
            });
        }
    }
}

/// Start a directory read and end it early with `ending`, and check that it returned before the
/// master closes the file
fn end_directory_read(harness: &mut MasterHarness, ending: Ending) {
    let reply = start_directory_read(harness, ending.config(), None);
    open(harness);
    harness.process_response(&ending.response());
    harness.expect_write(&close_file_request(0xC2, HANDLE));
    assert_eq!(entries(&reply), Some(Err(ending.error())));
}

// catches a directory read that returns something other than the error that ended its transfer,
// such as a block too long or empty that it accepts, or a block's size checked before its handle or
// its number, or that sends a CLOSE for a file never opened
#[test]
fn directory_read_fails_with_the_error_that_ended_the_transfer() {
    for failure in OPEN_FAILURES {
        named_case(format!("{failure:?}"), || {
            let mut master = super::quiet_association();
            let mut harness = master.begin();
            let reply = start_directory_read(&mut harness, read_config(), failure.credentials());
            failure.answer(&mut harness);
            assert_eq!(entries(&reply), Some(Err(failure.error())));
            expect_outcome(&mut harness, failure.first(), failure.outcome());
        });
    }
    for ending in ENDINGS.into_iter().filter(|ending| !ending.reader_aborts()) {
        named_case(format!("{ending:?}"), || {
            let mut master = super::quiet_association();
            let mut harness = master.begin();
            end_directory_read(&mut harness, ending);
            harness.process_response(&close_success(2));
            expect_outcome(&mut harness, FunctionCode::OpenFile, ending.outcome(Ok(2)));
        });
    }
}

// catches entries that don't parse taken for a shorter listing, or failing the task whose transfer
// and CLOSE succeeded
#[test]
fn directory_read_with_unparseable_entries_fails_the_read_but_not_the_task() {
    // a g70v7 entry for a file named "f", followed by a byte that isn't an entry
    const ENTRY_THEN_JUNK: &[u8] = &[
        20, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, b'f', 0x01,
    ];
    let config = FileReadConfig {
        max_block_size: 256,
        max_file_size: Some(64),
    };
    for data in [[0x01].as_slice(), ENTRY_THEN_JUNK] {
        named_case(format!("{data:?}"), || {
            let mut master = super::quiet_association();
            let mut harness = master.begin();
            let reply = start_directory_read(&mut harness, config, None);
            open(&mut harness);
            harness.process_response(&super::file_transport_response(
                1,
                HANDLE,
                super::last_block(0),
                data,
            ));
            assert_eq!(
                entries(&reply),
                Some(Err(ObjectParseError::InsufficientBytes.into()))
            );
            harness.expect_write_and_respond(&close_file_request(0xC2, HANDLE), &close_success(2));
            expect_outcome(&mut harness, FunctionCode::OpenFile, Ok(2));
        });
    }
}

// catches a CLOSE that fails, or times out, replacing the error that ended the transfer as the
// task's outcome
#[test]
fn directory_read_cleanup_that_fails_keeps_the_original_error() {
    for ending in CLEANUP_ENDINGS {
        for timeout in [false, true] {
            named_case(format!("{ending:?} timeout {timeout}"), || {
                let mut master = super::quiet_association();
                let mut harness = master.begin();
                end_directory_read(&mut harness, ending);
                let err = if timeout {
                    harness.advance(Duration::from_secs(2));
                    TaskErrorDetail::ResponseTimeout
                } else {
                    harness.process_response(&super::file_status_response(
                        2,
                        HANDLE,
                        0,
                        0,
                        FileStatus::InvalidHandle,
                    ));
                    return expect_outcome(
                        &mut harness,
                        FunctionCode::OpenFile,
                        ending.outcome(operation_failed()),
                    );
                };
                expect_outcome(&mut harness, FunctionCode::OpenFile, Err(err.into()));
            });
        }
    }
}

// ---------- over dnp3's Tokio I/O loop ----------
