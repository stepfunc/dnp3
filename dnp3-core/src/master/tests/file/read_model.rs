// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A file or directory read against a generated script of outstation answers, checked exchange by
//! exchange against a transfer model. For every request the model gives the bytes the master
//! sends (the AUTHENTICATE, the OPEN with the requested block size, each READ with the opened
//! handle and the next block number, the CLOSE), and what the reader is told once the answer is
//! handled and before the core runs on to send anything: the reported file size, each accepted
//! block in order, and exactly one of `completed` or `aborted`, so a callback held back until the
//! CLOSE fails. A directory read's requester gets the entries the accepted bytes hold, or the error
//! that ended the transfer, at the same point. The model also gives the task's outcome as the
//! application's diagnostics see it, and that nothing is sent or told once the task ends. It is
//! written from the transfer rules, sharing no code with `master/tasks/file`, so it is an
//! independent oracle. The listing's entries are encoded by hand, and the model knows where each
//! one ends.
//!
//! A block that breaks one rule (wrong handle, wrong block number, a size over the requested block
//! size or empty without being the last) ends the transfer with that rule's error. No rule says
//! which error wins when a block breaks several, so the model accepts any of them, while still
//! requiring the CLOSE and a failed task; a block that breaks one of these rules and also exceeds
//! the size limit must fail as the outstation's error, since that decides whether the task can
//! succeed. A status of success for another handle may be reported as either error.
//!
//! `file_reads_follow_the_transfer_model` reads files of up to 48 bytes in blocks of 1 to 8 bytes,
//! or of about 2049 bytes (often without a limit) in blocks of 1 to 8 or 100 to 400 bytes, so a
//! read can take more than 256 blocks. `directory_reads_follow_the_transfer_model` reads listings
//! near the default limit of 2048 bytes, of up to 200 bytes under a configured limit, or of about
//! 2049 bytes under a configured limit above the default (often exactly 2049). Entries of a
//! listing are split across blocks wherever the block sizes fall. The OPEN reports the content's
//! size, 65537 or any size, and a failed OPEN reports handle 0.
//!
//! Half the scripts are clean: the outstation answers every request correctly up to one
//! chosen ending, which completes (also with an empty last block), has the file reader abort (on
//! any block or the last), crosses the limit at a chosen block, or is a single fault at a chosen
//! block. The rest mix choices that may end the transfer early: credentials that fail or go
//! unanswered, an OPEN that fails or goes unanswered, the last-block flag on an earlier block or
//! none (optionally followed by an empty last block), a limit near the end of a block (-1, 0 or
//! +1), any small one or none, a reader abort on the file size or on a block, and at most one fault
//! among the first three answers or anywhere up to one past the planned blocks: silence, a status
//! (success or an error, for the opened handle, handle 0 or another, for the requested block or
//! the next), or a block with a wrong handle, a wrong block number, a size one or 65 bytes too long
//! or empty, or two of these. Wrong handles and block numbers are one more or one less, differ in
//! bit 16 only, or (for a handle) are 0. The CLOSE succeeds, fails, is for another handle or goes
//! unanswered.
//!
//! Not covered: responses that don't parse or have no object header, session ends and the other
//! interruptions, which the examples in `read_file.rs` cover for one block, the block size the
//! outstation returns at OPEN (never enforced), and the overflow of the block number or of the
//! byte count. The examples in `read_file.rs`, including the table of early endings, stay as
//! deterministic coverage.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "the model and generator count bytes, blocks and sequence numbers in small ranges"
)]

use core::time::Duration;

use proptest::prelude::*;
use proptest::sample::Index;

use super::{
    auth_response, file_status_response, file_transport_response, file_transport_status_response,
    quiet_association, task_events, ReaderEvent, RecordingReader,
};
use crate::app::{FileStatus, FunctionCode, ObjectParseError};
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::session::core_harness::MasterHarness;
use crate::master::tasks::file::directory::DirectoryResult;
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::{
    close_file_request, credentials, open_file_request, read_file_block_request, OpenFields,
    AUTH_REQUEST,
};
use crate::master::{FileAction, FileError, FileReadConfig, TaskError, TaskType};
use crate::util::test_support::proptest_config;

const NAME: &str = "f.txt";
/// The harness's response timeout
const TIMEOUT: Duration = Duration::from_secs(1);
/// The limit of a directory read without a configured one
const DIRECTORY_LIMIT: usize = 2048;
/// The bit of a block number that marks the last block
const LAST: u32 = 1 << 31;
/// A bit that a comparison of the low 16 bits misses
const BIT_16: u32 = 1 << 16;

// ---------- the script ----------

#[derive(Copy, Clone, Debug)]
enum AuthAnswer {
    /// an auth key, which isn't 0
    Key(u32),
    /// auth key 0: no permission
    Zero,
    Silent,
}

#[derive(Copy, Clone, Debug)]
enum OpenAnswer {
    Success,
    Status(FileStatus),
    Silent,
}

#[derive(Copy, Clone, Debug)]
enum CloseAnswer {
    Success,
    Status(FileStatus),
    /// success for another handle
    OtherHandle,
    Silent,
}

/// The outstation's answer to a READ
#[derive(Clone, Debug)]
enum Answer {
    Block {
        handle: u32,
        number: u32,
        data: Vec<u8>,
    },
    Status {
        handle: u32,
        number: u32,
        status: FileStatus,
    },
    Silent,
}

/// A directory's listing: its bytes, its entries (name and size) and where each entry ends
#[derive(Clone, Debug, Default)]
struct Listing {
    bytes: Vec<u8>,
    entries: Vec<(String, u32)>,
    ends: Vec<usize>,
}

#[derive(Clone, Debug)]
struct Script {
    /// a directory read rather than a file read
    directory: bool,
    /// the outstation asks for credentials, and answers the AUTHENTICATE so
    auth: Option<AuthAnswer>,
    open: OpenAnswer,
    /// the handle of the opened file
    handle: u32,
    /// the file size the OPEN response reports
    file_size: u32,
    /// the file reader aborts when told the file size
    abort_on_open: bool,
    config: FileReadConfig,
    /// the outstation's answers to each READ in turn; silence after the last
    reads: Vec<Answer>,
    /// the file reader aborts on this block
    abort_at: Option<u32>,
    close: CloseAnswer,
    /// a directory read's listing
    listing: Listing,
}

// ---------- the model ----------

/// How the transfer ends with an answer
#[derive(Clone, Debug)]
enum End {
    /// the last block arrived, after this many bytes in all
    Completed { total: usize },
    /// the transfer ended early with one of these errors
    Aborted(Vec<FileError>),
}

/// A request, its answer (or silence), and what the reader is told once it's answered
#[derive(Debug)]
struct Exchange {
    request: Vec<u8>,
    answer: Option<Vec<u8>>,
    /// the file reader answers its callback for this answer with `Abort`
    abort: bool,
    /// what the file reader is told before any end
    told: Vec<ReaderEvent>,
    end: Option<End>,
}

/// After a transfer ends early: whether the file is closed, and what decides the task
enum Cleanup {
    /// the outstation closed the file or didn't answer: nothing is sent, and the task fails so
    Fail(TaskError),
    /// the outstation broke a rule: the master closes the file, and the task fails
    CloseAndFail,
    /// the master ended the transfer, or it completed: the CLOSE decides the task
    Close,
}

struct Model<'a> {
    script: &'a Script,
    seq: u8,
    exchanges: Vec<Exchange>,
}

/// What the model expects of a script
struct Expected {
    exchanges: Vec<Exchange>,
    /// the function code of the first request
    first: FunctionCode,
    /// as the application's diagnostics see it; on success, the sequence of the last request
    outcome: Result<u8, TaskError>,
}

fn timeout() -> TaskError {
    TaskErrorDetail::ResponseTimeout.into()
}

fn unexpected() -> TaskError {
    TaskErrorDetail::UnexpectedResponseHeaders.into()
}

/// the outstation refused a request with a status
fn operation_failed() -> TaskError {
    TaskErrorDetail::OperationFailed.into()
}

fn error(err: FileErrorDetail) -> FileError {
    err.into()
}

impl Script {
    fn expected(&self) -> Expected {
        let mut model = Model {
            script: self,
            seq: 0,
            exchanges: Vec::new(),
        };
        let outcome = model.run();
        Expected {
            exchanges: model.exchanges,
            first: match self.auth {
                Some(_) => FunctionCode::AuthenticateFile,
                None => FunctionCode::OpenFile,
            },
            outcome,
        }
    }

    /// The most bytes the read accepts
    fn limit(&self) -> usize {
        match (self.config.max_file_size, self.directory) {
            (Some(limit), _) => limit,
            (None, true) => DIRECTORY_LIMIT,
            (None, false) => usize::MAX,
        }
    }
}

impl Model<'_> {
    fn exchange(
        &mut self,
        request: Vec<u8>,
        answer: Option<Vec<u8>>,
        told: Vec<ReaderEvent>,
        end: Option<End>,
    ) {
        self.exchanges.push(Exchange {
            request,
            answer,
            abort: false,
            told,
            end,
        });
        self.seq = (self.seq + 1) % 16;
    }

    /// Like [`Self::exchange`], with the file reader answering `Abort`, which ends the transfer
    fn exchange_aborting(
        &mut self,
        request: Vec<u8>,
        answer: Option<Vec<u8>>,
        told: Vec<ReaderEvent>,
    ) {
        let end = End::Aborted(vec![error(FileErrorDetail::AbortByUser)]);
        self.exchange(request, answer, told, Some(end));
        if let Some(exchange) = self.exchanges.last_mut() {
            exchange.abort = true;
        }
    }

    /// The request is answered so that the read fails with `err` before the file is open
    fn fail(
        &mut self,
        request: Vec<u8>,
        answer: Option<Vec<u8>>,
        err: FileError,
        outcome: TaskError,
    ) -> Result<u8, TaskError> {
        self.exchange(request, answer, vec![], Some(End::Aborted(vec![err])));
        Err(outcome)
    }

    fn run(&mut self) -> Result<u8, TaskError> {
        let script = self.script;
        let auth_key = match script.auth {
            None => 0,
            Some(AuthAnswer::Key(key)) => {
                let answer = auth_response(self.seq, key);
                self.exchange(AUTH_REQUEST.to_vec(), Some(answer), vec![], None);
                key
            }
            Some(AuthAnswer::Zero) => {
                let answer = Some(auth_response(self.seq, 0));
                let err = error(FileErrorDetail::NoPermission);
                return self.fail(AUTH_REQUEST.to_vec(), answer, err, operation_failed());
            }
            Some(AuthAnswer::Silent) => {
                return self.fail(AUTH_REQUEST.to_vec(), None, timeout().into(), timeout());
            }
        };

        let open = OpenFields {
            auth_key,
            file_size: 0,
            mode: 1,
            max_block_size: script.config.max_block_size,
            permissions: 0,
        };
        let request = open_file_request(self.seq, NAME, open);
        // the block size the outstation returns isn't the one the master enforces
        let answer = match script.open {
            OpenAnswer::Success => file_status_response(
                self.seq,
                script.handle,
                script.file_size,
                1,
                FileStatus::Success,
            ),
            // a failed OPEN reports handle 0 (IEEE 1815-2012 4.4.17.2.2)
            OpenAnswer::Status(status) => {
                let answer = Some(file_status_response(self.seq, 0, 0, 0, status));
                let err = error(FileErrorDetail::BadStatus(status));
                return self.fail(request, answer, err, operation_failed());
            }
            OpenAnswer::Silent => return self.fail(request, None, timeout().into(), timeout()),
        };
        let opened = vec![ReaderEvent::Opened(script.file_size)];
        if script.abort_on_open {
            self.exchange_aborting(request, Some(answer), opened);
            return self.close(Cleanup::Close);
        }
        self.exchange(request, Some(answer), opened, None);
        self.read()
    }

    /// Read blocks until the transfer ends
    fn read(&mut self) -> Result<u8, TaskError> {
        let script = self.script;
        let mut total: usize = 0;
        let mut answers = script.reads.iter();
        let mut block: u32 = 0;
        loop {
            let answer = answers.next().unwrap_or(&Answer::Silent);
            let request = read_file_block_request(self.seq, script.handle, block);
            let response = answer.response(self.seq);
            let (data, last) = match self.judge(answer, block, total) {
                Ok(accepted) => accepted,
                Err((errors, cleanup)) => {
                    self.exchange(request, response, vec![], Some(End::Aborted(errors)));
                    return self.close(cleanup);
                }
            };
            total += data.len();
            let told = vec![ReaderEvent::Block(block, data)];
            if script.abort_at == Some(block) {
                self.exchange_aborting(request, response, told);
                return self.close(Cleanup::Close);
            }
            if last {
                let end = Some(End::Completed { total });
                self.exchange(request, response, told, end);
                return self.close(Cleanup::Close);
            }
            self.exchange(request, response, told, None);
            block += 1;
        }
    }

    /// The data and last-block flag of an answer to the READ of `block`, after `total` bytes, or
    /// the errors any of which may end the transfer, and how
    fn judge(
        &self,
        answer: &Answer,
        block: u32,
        total: usize,
    ) -> Result<(Vec<u8>, bool), (Vec<FileError>, Cleanup)> {
        let opened = self.script.handle;
        let wrong_handle = error(FileErrorDetail::WrongHandle);
        match answer {
            Answer::Silent => Err((vec![timeout().into()], Cleanup::Fail(timeout()))),
            Answer::Status { handle, status, .. } => {
                if *status == FileStatus::Success {
                    // a status of success isn't an answer to a READ
                    let mut errors = vec![unexpected().into()];
                    if *handle != opened {
                        errors.push(wrong_handle);
                    }
                    Err((errors, Cleanup::CloseAndFail))
                } else if *handle == opened || *handle == 0 {
                    // the outstation closed the file, whatever block number it reports; handle 0
                    // is the invalid handle (IEEE 1815-2012 4.4.17.1.1)
                    let err = error(FileErrorDetail::BadStatus(*status));
                    Err((vec![err], Cleanup::Fail(operation_failed())))
                } else {
                    // an error for another file
                    Err((vec![wrong_handle], Cleanup::CloseAndFail))
                }
            }
            Answer::Block {
                handle,
                number,
                data,
            } => {
                let last = number & LAST != 0;
                let size = usize::from(self.script.config.max_block_size);
                let mut errors = Vec::new();
                if *handle != opened {
                    errors.push(wrong_handle);
                }
                if number & !LAST != block {
                    errors.push(error(FileErrorDetail::BadBlockNum));
                }
                if data.len() > size || (data.is_empty() && !last) {
                    errors.push(error(FileErrorDetail::BadBlockSize));
                }
                if !errors.is_empty() {
                    return Err((errors, Cleanup::CloseAndFail));
                }
                if total + data.len() > self.script.limit() {
                    let err = error(FileErrorDetail::MaxLengthExceeded);
                    return Err((vec![err], Cleanup::Close));
                }
                Ok((data.clone(), last))
            }
        }
    }

    /// Clean up after the transfer ended
    fn close(&mut self, cleanup: Cleanup) -> Result<u8, TaskError> {
        let fails = match cleanup {
            Cleanup::Fail(err) => return Err(err),
            Cleanup::CloseAndFail => true,
            Cleanup::Close => false,
        };
        let handle = self.script.handle;
        let seq = self.seq;
        let request = close_file_request(0xC0 | seq, handle);
        let (answer, closed) = match self.script.close {
            CloseAnswer::Success => {
                let answer = file_status_response(seq, handle, 0, 0, FileStatus::Success);
                (Some(answer), Ok(seq))
            }
            CloseAnswer::Status(status) => {
                let answer = file_status_response(seq, handle, 0, 0, status);
                (Some(answer), Err(operation_failed()))
            }
            CloseAnswer::OtherHandle => {
                let other = handle.wrapping_add(1);
                let answer = file_status_response(seq, other, 0, 0, FileStatus::Success);
                (Some(answer), Err(unexpected()))
            }
            CloseAnswer::Silent => (None, Err(timeout())),
        };
        let answered = answer.is_some();
        self.exchange(request, answer, vec![], None);
        if fails && answered {
            // once the outstation answers the CLOSE, the error that ended the transfer decides
            return Err(unexpected());
        }
        closed
    }
}

impl Answer {
    fn response(&self, seq: u8) -> Option<Vec<u8>> {
        match self {
            Answer::Block {
                handle,
                number,
                data,
            } => Some(file_transport_response(seq, *handle, *number, data)),
            Answer::Status {
                handle,
                number,
                status,
            } => Some(file_transport_status_response(
                seq, *handle, *number, *status,
            )),
            Answer::Silent => None,
        }
    }
}

/// What a directory read's requester gets: the names and sizes of its entries, or an error
type ListingResult = Result<Vec<(String, u32)>, FileError>;

impl Listing {
    /// What a directory read returns once it completed after the first `total` bytes of the
    /// listing: the entries they hold, if they end where an entry ends
    fn result(&self, total: usize) -> ListingResult {
        if total == 0 {
            return Ok(vec![]);
        }
        match self.ends.iter().position(|end| *end == total) {
            Some(last) => Ok(self.entries[..=last].to_vec()),
            None => Err(ObjectParseError::InsufficientBytes.into()),
        }
    }
}

// ---------- running a script ----------

fn start(
    script: &Script,
    harness: &mut MasterHarness,
    reader: &RecordingReader,
) -> Option<Slot<DirectoryResult>> {
    let credentials = script.auth.map(|_| credentials());
    if script.directory {
        return Some(harness.read_directory(NAME, script.config, credentials));
    }
    harness
        .read_file(NAME, script.config, reader.clone().into(), credentials)
        .unwrap();
    None
}

/// Check what the file reader was told for `exchange`
fn check_reader(reader: &RecordingReader, exchange: &Exchange) {
    let mut events = reader.pop();
    let last = match exchange.end {
        Some(_) => events.pop(),
        None => None,
    };
    assert_eq!(events, exchange.told);
    match (&exchange.end, last) {
        (None, _) => {}
        (Some(End::Completed { .. }), last) => assert_eq!(last, Some(ReaderEvent::Completed)),
        (Some(End::Aborted(errors)), Some(ReaderEvent::Aborted(err))) => {
            assert!(errors.contains(&err), "{err:?} is none of {errors:?}");
        }
        (Some(End::Aborted(errors)), last) => panic!("{last:?} isn't one of {errors:?}"),
    }
}

/// Check what a directory read's requester was given for `exchange`
fn check_listing(listing: &Listing, slot: &Slot<DirectoryResult>, exchange: &Exchange) {
    let given: Option<ListingResult> = slot.take().map(|result| {
        result.map(|entries| {
            entries
                .into_iter()
                .map(|info| (info.name, info.size))
                .collect()
        })
    });
    match (&exchange.end, given) {
        (None, given) => assert_eq!(given, None),
        (Some(End::Completed { total }), given) => {
            assert_eq!(given, Some(listing.result(*total)));
        }
        (Some(End::Aborted(errors)), Some(Err(err))) => {
            assert!(errors.contains(&err), "{err:?} is none of {errors:?}");
        }
        (Some(End::Aborted(errors)), given) => panic!("{given:?} isn't one of {errors:?}"),
    }
}

fn check(script: &Script) {
    let expected = script.expected();
    let mut master = quiet_association();
    let mut harness = master.begin();
    let reader = RecordingReader::default();
    let slot = start(script, &mut harness, &reader);

    let observe = |exchange: &Exchange| match &slot {
        None => check_reader(&reader, exchange),
        Some(slot) => check_listing(&script.listing, slot, exchange),
    };
    for exchange in &expected.exchanges {
        reader.set_action(if exchange.abort {
            FileAction::Abort
        } else {
            FileAction::Continue
        });
        harness.expect_write(&exchange.request);
        match &exchange.answer {
            Some(answer) => {
                // what the answer tells the reader, before the core sends anything
                harness.process_response_without_running(answer);
                observe(exchange);
                harness.run();
            }
            None => {
                harness.advance(TIMEOUT);
                observe(exchange);
            }
        }
    }

    assert_eq!(
        harness.assoc_events.pop(),
        task_events(TaskType::FileRead, expected.first, expected.outcome)
    );
    harness.expect_silence_for(TIMEOUT * 2);
    assert_eq!(reader.pop(), []);
    if let Some(slot) = &slot {
        assert!(slot.take().is_none());
    }
}

// ---------- the generator ----------

/// The size of a planned block, before it's cut to the data left
#[derive(Copy, Clone, Debug)]
enum Size {
    /// the requested block size
    Full,
    /// one less
    OneLess,
    /// 1 to the requested block size
    Any(u16),
}

/// Where the last-block flag goes
#[derive(Clone, Debug)]
enum Last {
    /// on the final block
    Final,
    /// on this block, which may be earlier
    At(Index),
    /// on no block, so the READ after the final block goes unanswered
    Missing,
    /// on an empty block after the final block
    EmptyAfter,
}

/// The size limit
#[derive(Clone, Debug)]
enum Limit {
    /// none configured
    Default,
    /// the bytes up to the end of a planned block, -1, 0 or +1
    Prefix(Index, i8),
    /// this many bytes
    Fixed(usize),
    /// one less than the bytes up to the end of a planned block, so that block crosses it
    Before(Index),
    /// the size of the content, which a correct transfer reaches exactly; none for a file larger
    /// than the default limit of a directory, and none for a listing within that limit
    Unreached,
}

/// A wrong handle or block number
#[derive(Copy, Clone, Debug)]
enum Wrong {
    Next,
    Previous,
    /// differs only in bit 16
    Bit16,
    /// 0, which is a wrong handle for a data block
    Zero,
}

impl Wrong {
    fn apply(self, value: u32) -> u32 {
        match self {
            Wrong::Next => value.wrapping_add(1),
            Wrong::Previous => value.wrapping_sub(1),
            Wrong::Bit16 => value ^ BIT_16,
            Wrong::Zero => 0,
        }
    }

    /// `number`, a block number, made wrong without changing its last-block flag
    fn number(self, number: u32) -> u32 {
        (number & LAST) | (self.apply(number & !LAST) & !LAST)
    }
}

#[derive(Copy, Clone, Debug)]
enum StatusHandle {
    Opened,
    Zero,
    Wrong(Wrong),
}

#[derive(Copy, Clone, Debug)]
enum BlockSize {
    Planned,
    /// longer than the requested block size by one byte and this many more
    TooLong(usize),
    Empty,
}

/// What replaces one answer
#[derive(Clone, Debug)]
enum Fault {
    Silent,
    /// a status for the handle, about the requested block, or the next one if `next`
    Status {
        status: FileStatus,
        handle: StatusHandle,
        next: bool,
    },
    /// the planned block (an empty one after the final block), changed
    Block {
        handle: Option<Wrong>,
        number: Option<Wrong>,
        size: BlockSize,
    },
}

/// Which answer a fault replaces
#[derive(Clone, Debug)]
enum At {
    /// one of the first three, or one past the planned blocks if there are fewer
    Early(Index),
    /// any, or one past the planned blocks
    Anywhere(Index),
    /// any planned block
    Planned(Index),
}

#[derive(Clone, Debug)]
enum Abort {
    None,
    OnOpen,
    AtBlock(Index),
    /// on the block with the last-block flag
    OnLast,
}

/// How a clean script ends
#[derive(Clone, Debug)]
enum Ending {
    Complete,
    /// with an empty last block after the data
    EmptyLast,
    ReaderAbort,
    ReaderAbortOnLast,
    /// a block crosses the limit
    OverLimit,
    Fault(Fault),
}

/// The choices a script is built from
#[derive(Clone, Debug)]
struct Plan {
    directory: bool,
    auth: Option<AuthAnswer>,
    open: OpenAnswer,
    handle: u32,
    /// the file size the OPEN reports, if not the content's
    reported: Option<u32>,
    block_size: u16,
    /// the bytes of the file or listing
    len: usize,
    sizes: Vec<Size>,
    last: Last,
    limit: Limit,
    fault: Option<(At, Fault)>,
    abort: Abort,
    close: CloseAnswer,
    /// the lengths of a listing's names, used in turn
    names: Vec<u8>,
    /// the listing ends with a byte that isn't an entry
    junk: bool,
    /// a clean script to one ending at a chosen block, which overrides the choices that could end
    /// it earlier
    clean: Option<(Index, Ending)>,
}

impl Plan {
    /// The plan with a clean script's choices
    fn cleaned(mut self) -> Self {
        let Some((index, ending)) = self.clean.take() else {
            return self;
        };
        if let Some(AuthAnswer::Zero | AuthAnswer::Silent) = self.auth {
            self.auth = None;
        }
        self.open = OpenAnswer::Success;
        self.last = Last::Final;
        self.limit = Limit::Unreached;
        self.fault = None;
        self.abort = Abort::None;
        match ending {
            Ending::Complete => {}
            Ending::EmptyLast => self.last = Last::EmptyAfter,
            Ending::ReaderAbort => self.abort = Abort::AtBlock(index),
            Ending::ReaderAbortOnLast => self.abort = Abort::OnLast,
            Ending::OverLimit => self.limit = Limit::Before(index),
            Ending::Fault(fault) => self.fault = Some((At::Planned(index), fault)),
        }
        self
    }

    fn script(self) -> Script {
        let plan = self.cleaned();
        let (content, listing) = if plan.directory {
            let listing = listing(plan.len, &plan.names, plan.junk);
            (listing.bytes.clone(), listing)
        } else {
            let content = (0..plan.len)
                .map(|i| u8::try_from(i % 251).unwrap())
                .collect();
            (content, Listing::default())
        };
        let blocks = plan.blocks(content.len());
        let end_of = |index: Index| blocks[index.index(blocks.len())].1;
        let limit = match plan.limit {
            Limit::Default => None,
            Limit::Prefix(index, delta) => {
                Some(end_of(index).saturating_add_signed(isize::from(delta)))
            }
            Limit::Fixed(limit) => Some(limit),
            Limit::Before(index) => Some(end_of(index).saturating_sub(1)),
            Limit::Unreached => {
                Some(content.len()).filter(|len| plan.directory == (*len > DIRECTORY_LIMIT))
            }
        };
        let mut reads: Vec<Answer> = blocks
            .iter()
            .enumerate()
            .map(|(i, (start, end))| Answer::Block {
                handle: plan.handle,
                number: u32::try_from(i).unwrap(),
                data: content[*start..*end].to_vec(),
            })
            .collect();
        match plan.last {
            Last::Final => set_last(reads.last_mut()),
            Last::At(index) => {
                let at = index.index(reads.len());
                set_last(reads.get_mut(at));
            }
            Last::Missing => {}
            Last::EmptyAfter => reads.push(Answer::Block {
                handle: plan.handle,
                number: u32::try_from(reads.len()).unwrap() | LAST,
                data: vec![],
            }),
        }
        let abort_at = match plan.abort {
            Abort::AtBlock(index) => Some(index.index(reads.len())),
            Abort::OnLast => Some(reads.len() - 1),
            Abort::None | Abort::OnOpen => None,
        }
        .map(|at| u32::try_from(at).unwrap());
        if let Some((at, fault)) = plan.fault.clone() {
            let at = match at {
                At::Early(index) => index.index((reads.len() + 1).min(3)),
                At::Anywhere(index) => index.index(reads.len() + 1),
                At::Planned(index) => index.index(reads.len()),
            };
            plan.apply(&mut reads, at, fault);
        }
        Script {
            directory: plan.directory,
            auth: plan.auth,
            open: plan.open,
            handle: plan.handle,
            file_size: plan
                .reported
                .unwrap_or_else(|| u32::try_from(content.len()).unwrap()),
            abort_on_open: matches!(plan.abort, Abort::OnOpen),
            config: FileReadConfig {
                max_block_size: plan.block_size,
                max_file_size: limit,
            },
            reads,
            abort_at,
            close: plan.close,
            listing,
        }
    }

    /// The start and end of each planned block of `len` bytes; one empty block if there are none
    fn blocks(&self, len: usize) -> Vec<(usize, usize)> {
        let full = usize::from(self.block_size);
        let mut blocks = Vec::new();
        let mut start = 0;
        while start < len {
            let size = match self.sizes[blocks.len() % self.sizes.len()] {
                Size::Full => full,
                Size::OneLess => (full - 1).max(1),
                Size::Any(x) => 1 + usize::from(x) % full,
            };
            let end = (start + size).min(len);
            blocks.push((start, end));
            start = end;
        }
        if blocks.is_empty() {
            blocks.push((0, 0));
        }
        blocks
    }

    /// Replace the answer at `at`, which is a block or one past the end, and drop those after it
    fn apply(&self, reads: &mut Vec<Answer>, at: usize, fault: Fault) {
        let (number, data) = match reads.get(at) {
            Some(Answer::Block { number, data, .. }) => (*number, data.clone()),
            _ => (u32::try_from(at).unwrap(), vec![]),
        };
        let answer = match fault {
            Fault::Silent => Answer::Silent,
            Fault::Status {
                status,
                handle,
                next,
            } => Answer::Status {
                handle: match handle {
                    StatusHandle::Opened => self.handle,
                    StatusHandle::Zero => 0,
                    StatusHandle::Wrong(wrong) => wrong.apply(self.handle),
                },
                number: (number & !LAST) + u32::from(next),
                status,
            },
            Fault::Block {
                handle,
                number: wrong_number,
                size,
            } => Answer::Block {
                handle: handle.map_or(self.handle, |wrong| wrong.apply(self.handle)),
                number: wrong_number.map_or(number, |wrong| wrong.number(number)),
                data: match size {
                    BlockSize::Planned => data,
                    BlockSize::TooLong(extra) => {
                        vec![0xAA; usize::from(self.block_size) + 1 + extra]
                    }
                    BlockSize::Empty => vec![],
                },
            },
        };
        reads.truncate(at);
        reads.push(answer);
    }
}

fn set_last(answer: Option<&mut Answer>) {
    if let Some(Answer::Block { number, .. }) = answer {
        *number |= LAST;
    }
}

/// A listing of about `len` bytes, whose names take their lengths from `names` in turn, ending
/// with a byte that isn't an entry if `junk`
fn listing(len: usize, names: &[u8], junk: bool) -> Listing {
    let mut listing = Listing::default();
    // an entry takes 20 bytes and its name, which isn't empty
    let mut left = if (1..=20).contains(&len) { 21 } else { len };
    while left > 0 {
        let name_len = if left > 80 {
            usize::from(names[listing.entries.len() % names.len()])
        } else {
            left - 20
        };
        let i = listing.entries.len();
        let letter = b'a' + u8::try_from(i % 26).unwrap();
        let name = String::from_utf8(vec![letter; name_len]).unwrap();
        let size = u32::try_from(i).unwrap() * 3;
        listing.bytes.extend(entry(&name, size));
        listing.ends.push(listing.bytes.len());
        listing.entries.push((name, size));
        left -= 20 + name_len;
    }
    if junk {
        listing.bytes.push(0x01);
    }
    listing
}

/// A g70v7 entry for a simple file, encoded by hand
fn entry(name: &str, size: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend(20u16.to_le_bytes()); // offset of the name
    bytes.extend(u16::try_from(name.len()).unwrap().to_le_bytes());
    bytes.extend(1u16.to_le_bytes()); // a simple file
    bytes.extend(size.to_le_bytes());
    bytes.extend([0; 6]); // time of creation
    bytes.extend([0; 2]); // permissions
    bytes.extend([0; 2]); // request ID
    bytes.extend(name.as_bytes());
    bytes
}

fn auth() -> impl Strategy<Value = Option<AuthAnswer>> {
    prop_oneof![
        12 => Just(None),
        6 => (1..=u32::MAX).prop_map(|key| Some(AuthAnswer::Key(key))),
        1 => Just(Some(AuthAnswer::Zero)),
        1 => Just(Some(AuthAnswer::Silent)),
    ]
}

fn open() -> impl Strategy<Value = OpenAnswer> {
    prop_oneof![
        18 => Just(OpenAnswer::Success),
        1 => Just(OpenAnswer::Status(FileStatus::FileNotFound)),
        1 => Just(OpenAnswer::Silent),
    ]
}

fn close() -> impl Strategy<Value = CloseAnswer> {
    prop_oneof![
        7 => Just(CloseAnswer::Success),
        1 => Just(CloseAnswer::Status(FileStatus::InvalidHandle)),
        1 => Just(CloseAnswer::OtherHandle),
        1 => Just(CloseAnswer::Silent),
    ]
}

/// The content's size, a size past 16 bits, or any
fn reported() -> impl Strategy<Value = Option<u32>> {
    prop_oneof![Just(None), Just(Some(65_537)), any::<u32>().prop_map(Some),]
}

fn sizes() -> impl Strategy<Value = Vec<Size>> {
    prop::collection::vec(
        prop_oneof![
            Just(Size::Full),
            Just(Size::OneLess),
            any::<u16>().prop_map(Size::Any),
        ],
        1..=6,
    )
}

/// The last-block flag on the final block, weighted `final_weight` to 4 for the others
fn last(final_weight: u32) -> impl Strategy<Value = Last> {
    prop_oneof![
        final_weight => Just(Last::Final),
        2 => any::<Index>().prop_map(Last::At),
        1 => Just(Last::Missing),
        1 => Just(Last::EmptyAfter),
    ]
}

/// No limit, weighted `default_weight` to 4 for a limit [`near`] the data
fn limit(len: usize, default_weight: u32) -> impl Strategy<Value = Limit> {
    prop_oneof![
        default_weight => Just(Limit::Default),
        4 => near(len),
    ]
}

/// A limit near the end of a planned block, or any one up to `len` + 5
fn near(len: usize) -> impl Strategy<Value = Limit> {
    prop_oneof![
        3 => (any::<Index>(), -1i8..=1).prop_map(|(index, delta)| Limit::Prefix(index, delta)),
        1 => (0..=len + 5).prop_map(Limit::Fixed),
    ]
}

/// A wrong handle, more often one that differs only in bit 16 or is 0
fn wrong_handle() -> impl Strategy<Value = Wrong> {
    prop_oneof![
        1 => Just(Wrong::Next),
        2 => Just(Wrong::Bit16),
        2 => Just(Wrong::Zero),
    ]
}

/// A wrong block number, more often one that differs only in bit 16
fn wrong_number() -> impl Strategy<Value = Wrong> {
    prop_oneof![
        1 => Just(Wrong::Next),
        1 => Just(Wrong::Previous),
        2 => Just(Wrong::Bit16),
    ]
}

fn wrong_size() -> impl Strategy<Value = BlockSize> {
    prop_oneof![
        2 => Just(BlockSize::TooLong(64)),
        2 => Just(BlockSize::TooLong(0)),
        1 => Just(BlockSize::Empty),
    ]
}

fn status() -> impl Strategy<Value = Fault> {
    let status = prop_oneof![
        Just(FileStatus::Success),
        Just(FileStatus::BlockSeq),
        Just(FileStatus::Fatal),
        Just(FileStatus::Other(10)),
    ];
    let handle = prop_oneof![
        Just(StatusHandle::Opened),
        Just(StatusHandle::Zero),
        wrong_handle().prop_map(StatusHandle::Wrong),
    ];
    (status, handle, any::<bool>()).prop_map(|(status, handle, next)| Fault::Status {
        status,
        handle,
        next,
    })
}

/// Silence, a status, or a block that breaks one rule
fn single_fault() -> impl Strategy<Value = Fault> {
    let block = |handle, number, size| Fault::Block {
        handle,
        number,
        size,
    };
    prop_oneof![
        1 => Just(Fault::Silent),
        2 => status(),
        2 => wrong_handle().prop_map(move |h| block(Some(h), None, BlockSize::Planned)),
        2 => wrong_number().prop_map(move |n| block(None, Some(n), BlockSize::Planned)),
        3 => wrong_size().prop_map(move |size| block(None, None, size)),
    ]
}

/// A single fault, or a block that breaks two rules
fn fault() -> impl Strategy<Value = Fault> {
    let both = prop_oneof![
        (wrong_handle(), wrong_number()).prop_map(|(handle, number)| Fault::Block {
            handle: Some(handle),
            number: Some(number),
            size: BlockSize::Planned,
        }),
        (wrong_number(), wrong_size()).prop_map(|(number, size)| Fault::Block {
            handle: None,
            number: Some(number),
            size,
        }),
    ];
    prop_oneof![3 => single_fault(), 1 => both]
}

/// No fault, or one at an answer up to one past the planned blocks, weighted `none` to `some`
fn placed_fault(none: u32, some: u32) -> impl Strategy<Value = Option<(At, Fault)>> {
    let at = prop_oneof![
        any::<Index>().prop_map(At::Early),
        any::<Index>().prop_map(At::Anywhere),
    ];
    prop_oneof![
        none => Just(None),
        some => (at, fault()).prop_map(Some),
    ]
}

/// No clean script, or one ending at a chosen block, from `endings`
fn clean<E: Strategy<Value = Ending>>(
    endings: E,
) -> impl Strategy<Value = Option<(Index, Ending)>> {
    prop_oneof![Just(None), (any::<Index>(), endings).prop_map(Some)]
}

fn file_abort() -> impl Strategy<Value = Abort> {
    prop_oneof![
        15 => Just(Abort::None),
        1 => Just(Abort::OnOpen),
        3 => any::<Index>().prop_map(Abort::AtBlock),
        1 => Just(Abort::OnLast),
    ]
}

fn handle() -> impl Strategy<Value = u32> {
    prop_oneof![Just(0xDEAD_CAFE), any::<u32>()]
}

/// The requested block size, the file's size and its limit: up to 48 bytes in small blocks, or
/// about 2049 bytes, more often without a limit, in small or large blocks
fn file_sizes() -> impl Strategy<Value = (u16, usize, Limit)> {
    let small = (1u16..=8, 0usize..=48)
        .prop_flat_map(|(block_size, len)| (Just(block_size), Just(len), limit(len, 1)));
    let large = (
        prop_oneof![1u16..=8, 100u16..=400],
        prop_oneof![Just(2049), 2040usize..=2100],
    )
        .prop_flat_map(|(block_size, len)| (Just(block_size), Just(len), limit(len, 8)));
    prop_oneof![3 => small, 1 => large]
}

fn file_plan() -> impl Strategy<Value = Plan> {
    let endings = prop_oneof![
        1 => Just(Ending::Complete),
        1 => Just(Ending::EmptyLast),
        1 => Just(Ending::ReaderAbort),
        1 => Just(Ending::ReaderAbortOnLast),
        2 => Just(Ending::OverLimit),
        8 => single_fault().prop_map(Ending::Fault),
    ];
    (
        (auth(), open(), handle(), close(), reported()),
        (
            file_sizes(),
            sizes(),
            last(6),
            placed_fault(1, 3),
            file_abort(),
        ),
        clean(endings),
    )
        .prop_map(
            |(
                (auth, open, handle, close, reported),
                ((block_size, len, limit), sizes, last, fault, abort),
                clean,
            )| Plan {
                directory: false,
                auth,
                open,
                handle,
                reported,
                block_size,
                len,
                sizes,
                last,
                limit,
                fault,
                abort,
                close,
                names: vec![1],
                junk: false,
                clean,
            },
        )
}

/// The requested block size, the listing's size and its limit: near the default limit in large
/// blocks, a short one in small blocks under a limit near a block's end, or a listing of about
/// 2049 bytes under a configured limit above the default
fn directory_sizes() -> impl Strategy<Value = (u16, usize, Limit)> {
    let default = (
        100u16..=400,
        prop_oneof![
            1 => Just(DIRECTORY_LIMIT - 1),
            2 => Just(DIRECTORY_LIMIT),
            3 => Just(DIRECTORY_LIMIT + 1),
            1 => 0..=DIRECTORY_LIMIT + 50,
        ],
    )
        .prop_map(|(block_size, len)| (block_size, len, Limit::Default));
    let configured = (8u16..=64, 0usize..=200)
        .prop_flat_map(|(block_size, len)| (Just(block_size), Just(len), limit(len, 1)));
    let large = (
        100u16..=400,
        prop_oneof![3 => Just(DIRECTORY_LIMIT + 1), 1 => DIRECTORY_LIMIT..=DIRECTORY_LIMIT + 50],
    )
        .prop_flat_map(|(block_size, len)| {
            let limit = prop_oneof![
                2 => Just(Limit::Fixed(DIRECTORY_LIMIT + 1)),
                1 => near(len),
            ];
            (Just(block_size), Just(len), limit)
        });
    prop_oneof![2 => default, 1 => configured, 1 => large]
}

fn directory_plan() -> impl Strategy<Value = Plan> {
    let endings = prop_oneof![
        1 => Just(Ending::Complete),
        1 => Just(Ending::EmptyLast),
        2 => Just(Ending::OverLimit),
        4 => single_fault().prop_map(Ending::Fault),
    ];
    (
        (auth(), open(), handle(), close()),
        (directory_sizes(), sizes(), last(16), placed_fault(2, 1)),
        (
            prop::collection::vec(1u8..=40, 1..=8),
            prop::bool::weighted(0.1),
            clean(endings),
        ),
    )
        .prop_map(
            |(
                (auth, open, handle, close),
                ((block_size, len, limit), sizes, last, fault),
                (names, junk, clean),
            )| Plan {
                directory: true,
                auth,
                open,
                handle,
                reported: None,
                block_size,
                len,
                sizes,
                last,
                limit,
                fault,
                abort: Abort::None,
                close,
                names,
                junk,
                clean,
            },
        )
}

proptest! {
    #![proptest_config(proptest_config(96))]

    #[test]
    fn file_reads_follow_the_transfer_model(plan in file_plan()) {
        check(&plan.script());
    }
}

proptest! {
    #![proptest_config(proptest_config(32))]

    #[test]
    fn directory_reads_follow_the_transfer_model(plan in directory_plan()) {
        check(&plan.script());
    }
}
