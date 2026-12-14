// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A file or directory read against a generated script of outstation answers, checked exchange by
//! exchange against a transfer model. For every request the model gives the bytes the master
//! sends (the AUTHENTICATE, the OPEN with the requested block size, each READ with the opened
//! handle and the next block number, the CLOSE), and what the reader is told once the answer
//! arrives: the file size, each accepted block in order, and exactly one of `completed` or
//! `aborted`, before any CLOSE. A directory read's requester gets the entries collected from every
//! block, or the error that ended the transfer, at the same point. The model also gives the
//! task's outcome as the application's diagnostics see it, and that nothing is sent once the task
//! ends. It is written from the transfer rules (the check order handle, block number, block size,
//! cumulative size limit, and who ended the transfer deciding whether the CLOSE decides the task),
//! sharing no code with `master/tasks/file`, so it is an independent oracle. The listing's entries
//! are encoded by hand, and the model knows where each one ends.
//!
//! `file_reads_follow_the_transfer_model` reads files with blocks of 1 to 8 bytes and up to 48
//! bytes of data; `directory_reads_follow_the_transfer_model` reads listings either near the
//! default limit of 2048 bytes in blocks of 100 to 400 bytes, or of up to 200 bytes with a
//! configured limit in blocks of 8 to 64 bytes. Each script plans blocks of the requested size,
//! one less or any size, puts the last-block flag on the final block, an earlier one or none
//! (optionally followed by an empty last block), and sets a limit of a prefix of the planned
//! blocks minus one, exactly or plus one (so that it is often crossed only after several
//! blocks), any small value or none (for a directory, the default). Entries of a listing are split
//! across blocks wherever the block sizes fall. At most one answer, among the first three or any
//! up to one past the planned blocks, is replaced by silence, a status (success or an error, for
//! the opened handle, handle 0 or another) or a block with a wrong handle, a wrong block number
//! (one more or one less), a size one byte or 65 bytes too long or empty, or two of these (handle
//! and number, number and size), so that the order of the checks shows; a block far too long
//! also crosses any small limit. Optionally the outstation asks for credentials, the OPEN fails or
//! goes unanswered, the file reader aborts on the file size or on one block, the listing ends with
//! a byte that isn't an entry, and the CLOSE fails, is for the wrong handle or goes unanswered.
//!
//! The cases it is built to reach include a limit crossed only after several blocks, totals one
//! below, at and one above the limit (2047, 2048 and 2049 bytes for a directory's default), an
//! empty last block, a truncated listing, and a block that breaks two rules. Some come up in only
//! part of the runs: a block both too long and over the limit, and a wrong handle with a wrong
//! block number in a directory read.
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
use proptest::test_runner::TestCaseError;

use super::{
    auth_response, file_status_response, file_transport_response, file_transport_status_response,
    quiet_association, task_events, ReaderEvent, RecordingReader,
};
use crate::app::{FileStatus, FunctionCode, ObjectParseError};
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::session::core_harness::MasterHarness;
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::{
    close_file_request, credentials, open_file_request, read_file_block_request, OpenFields,
    AUTH_REQUEST,
};
use crate::master::{FileAction, FileError, FileInfo, FileReadConfig, TaskError, TaskType};
use crate::util::test_support::proptest_config;

const NAME: &str = "f.txt";
/// The harness's response timeout
const TIMEOUT: Duration = Duration::from_secs(1);
/// The limit of a directory read without a configured one
const DIRECTORY_LIMIT: usize = 2048;
/// The bit of a block number that marks the last block
const LAST: u32 = 1 << 31;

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
    /// the file reader aborts on the block of this READ
    abort_at: Option<usize>,
    close: CloseAnswer,
    /// a directory read's listing
    listing: Listing,
}

// ---------- the model ----------

/// A request, its answer (or silence) and what the reader is told once it's answered
#[derive(Debug)]
struct Exchange {
    request: Vec<u8>,
    answer: Option<Vec<u8>>,
    /// the file reader answers its callback for this answer with `Abort`
    abort: bool,
    told: Vec<ReaderEvent>,
}

/// How the transfer ends when a response ends it early, apart from an error status
enum Cleanup {
    /// the master closes the file
    Close,
    /// the outstation closed the file, or didn't answer: nothing is sent
    None,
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
    /// on success, the sequence of the last request
    outcome: Result<u8, FileErrorDetail>,
}

fn timeout() -> FileErrorDetail {
    FileErrorDetail::Task(TaskErrorDetail::ResponseTimeout)
}

fn unexpected() -> FileErrorDetail {
    FileErrorDetail::Task(TaskErrorDetail::UnexpectedResponseHeaders)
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
    fn exchange(&mut self, request: Vec<u8>, answer: Option<Vec<u8>>, told: Vec<ReaderEvent>) {
        self.exchange_with(request, answer, false, told);
    }

    fn exchange_with(
        &mut self,
        request: Vec<u8>,
        answer: Option<Vec<u8>>,
        abort: bool,
        told: Vec<ReaderEvent>,
    ) {
        self.exchanges.push(Exchange {
            request,
            answer,
            abort,
            told,
        });
        self.seq = (self.seq + 1) % 16;
    }

    /// The request is answered so that the read fails with `err` before the file is open
    fn fail(
        &mut self,
        request: Vec<u8>,
        answer: Option<Vec<u8>>,
        err: FileErrorDetail,
    ) -> Result<u8, FileErrorDetail> {
        self.exchange(request, answer, vec![ReaderEvent::Aborted(err.into())]);
        Err(err)
    }

    fn run(&mut self) -> Result<u8, FileErrorDetail> {
        let script = self.script;
        let auth_key = match script.auth {
            None => 0,
            Some(AuthAnswer::Key(key)) => {
                let answer = auth_response(self.seq, key);
                self.exchange(AUTH_REQUEST.to_vec(), Some(answer), vec![]);
                key
            }
            Some(AuthAnswer::Zero) => {
                let answer = auth_response(self.seq, 0);
                return self.fail(
                    AUTH_REQUEST.to_vec(),
                    Some(answer),
                    FileErrorDetail::NoPermission,
                );
            }
            Some(AuthAnswer::Silent) => return self.fail(AUTH_REQUEST.to_vec(), None, timeout()),
        };

        let open = OpenFields {
            auth_key,
            file_size: 0,
            mode: 1,
            max_block_size: script.config.max_block_size,
            permissions: 0,
        };
        let request = open_file_request(self.seq, NAME, open);
        let status = match script.open {
            OpenAnswer::Success => FileStatus::Success,
            OpenAnswer::Status(status) => status,
            OpenAnswer::Silent => return self.fail(request, None, timeout()),
        };
        // the block size the outstation returns isn't the one the master enforces
        let answer = file_status_response(self.seq, script.handle, script.file_size, 1, status);
        if status != FileStatus::Success {
            return self.fail(request, Some(answer), FileErrorDetail::BadStatus(status));
        }
        let opened = ReaderEvent::Opened(script.file_size);
        if script.abort_on_open {
            let aborted = ReaderEvent::Aborted(FileErrorDetail::AbortByUser.into());
            self.exchange_with(request, Some(answer), true, vec![opened, aborted]);
            return self.close(Some(FileErrorDetail::AbortByUser));
        }
        self.exchange(request, Some(answer), vec![opened]);
        self.read()
    }

    /// Read blocks until the transfer ends
    fn read(&mut self) -> Result<u8, FileErrorDetail> {
        let script = self.script;
        let mut block: u32 = 0;
        let mut total: usize = 0;
        let mut i = 0;
        loop {
            let request = read_file_block_request(self.seq, script.handle, block);
            let answer = script.reads.get(i).cloned().unwrap_or(Answer::Silent);
            let response = answer.response(self.seq);
            let (data, last) = match self.judge(&answer, block, total) {
                Ok(accepted) => accepted,
                Err((err, cleanup)) => {
                    let told = vec![ReaderEvent::Aborted(err.into())];
                    self.exchange(request, response, told);
                    return match cleanup {
                        Cleanup::Close => self.close(Some(err)),
                        Cleanup::None => Err(err),
                    };
                }
            };
            total += data.len();
            let mut told = vec![ReaderEvent::Block(block, data)];
            if script.abort_at == Some(i) {
                told.push(ReaderEvent::Aborted(FileErrorDetail::AbortByUser.into()));
                self.exchange_with(request, response, true, told);
                return self.close(Some(FileErrorDetail::AbortByUser));
            }
            if last {
                told.push(ReaderEvent::Completed);
                self.exchange(request, response, told);
                return self.close(None);
            }
            self.exchange(request, response, told);
            block += 1;
            i += 1;
        }
    }

    /// The data and last-block flag of an answer to the READ of `block`, after `total` bytes, or
    /// the error it ends the transfer with
    fn judge(
        &self,
        answer: &Answer,
        block: u32,
        total: usize,
    ) -> Result<(Vec<u8>, bool), (FileErrorDetail, Cleanup)> {
        let opened = self.script.handle;
        match answer {
            Answer::Silent => Err((timeout(), Cleanup::None)),
            Answer::Status { handle, status, .. } => {
                let err = if *handle != opened && (*status == FileStatus::Success || *handle != 0) {
                    FileErrorDetail::WrongHandle
                } else if *status == FileStatus::Success {
                    unexpected()
                } else {
                    // the outstation closed the file
                    return Err((FileErrorDetail::BadStatus(*status), Cleanup::None));
                };
                Err((err, Cleanup::Close))
            }
            Answer::Block {
                handle,
                number,
                data,
            } => {
                let last = number & LAST != 0;
                let size = usize::from(self.script.config.max_block_size);
                let err = if *handle != opened {
                    FileErrorDetail::WrongHandle
                } else if number & !LAST != block {
                    FileErrorDetail::BadBlockNum
                } else if data.len() > size || (data.is_empty() && !last) {
                    FileErrorDetail::BadBlockSize
                } else if total + data.len() > self.script.limit() {
                    FileErrorDetail::MaxLengthExceeded
                } else {
                    return Ok((data.clone(), last));
                };
                Err((err, Cleanup::Close))
            }
        }
    }

    /// Close the file. If the transfer ended early with `early`, the task fails with it unless the
    /// master ended the transfer itself; otherwise, and when the CLOSE goes unanswered, the CLOSE
    /// decides the task
    fn close(&mut self, early: Option<FileErrorDetail>) -> Result<u8, FileErrorDetail> {
        let handle = self.script.handle;
        let seq = self.seq;
        let request = close_file_request(0xC0 | seq, handle);
        let (answer, closed) = match self.script.close {
            CloseAnswer::Success => (
                Some(file_status_response(seq, handle, 0, 0, FileStatus::Success)),
                Ok(seq),
            ),
            CloseAnswer::Status(status) => (
                Some(file_status_response(seq, handle, 0, 0, status)),
                Err(FileErrorDetail::BadStatus(status)),
            ),
            CloseAnswer::OtherHandle => (
                Some(file_status_response(
                    seq,
                    handle.wrapping_add(1),
                    0,
                    0,
                    FileStatus::Success,
                )),
                Err(FileErrorDetail::WrongHandle),
            ),
            CloseAnswer::Silent => (None, Err(timeout())),
        };
        self.exchange(request, answer, vec![]);
        match (early, self.script.close) {
            (_, CloseAnswer::Silent)
            | (None | Some(FileErrorDetail::AbortByUser | FileErrorDetail::MaxLengthExceeded), _) => {
                closed
            }
            (Some(err), _) => Err(err),
        }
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

impl Listing {
    /// What a directory read returns once it completed with `accepted`, a prefix of the listing:
    /// the entries it holds whole, if it ends where an entry ends
    fn parse(&self, accepted: &[u8]) -> Result<Vec<(String, u32)>, FileError> {
        assert_eq!(accepted, &self.bytes[..accepted.len()]);
        if accepted.is_empty() {
            return Ok(vec![]);
        }
        match self.ends.iter().position(|end| *end == accepted.len()) {
            Some(last) => Ok(self.entries[..=last].to_vec()),
            None => Err(ObjectParseError::InsufficientBytes.into()),
        }
    }
}

/// How the application's diagnostics see a task end with `outcome`
fn diagnosed(outcome: Result<u8, FileErrorDetail>) -> Result<u8, TaskError> {
    outcome.map_err(|err| match err {
        FileErrorDetail::Task(err) => err.into(),
        FileErrorDetail::BadStatus(_)
        | FileErrorDetail::WrongHandle
        | FileErrorDetail::NoPermission
        | FileErrorDetail::BadBlockNum
        | FileErrorDetail::BadBlockSize
        | FileErrorDetail::AbortByUser
        | FileErrorDetail::MaxLengthExceeded => TaskErrorDetail::UnexpectedResponseHeaders.into(),
    })
}

// ---------- running a script ----------

/// What a directory read's requester was given
type ListingResult = Result<Vec<(String, u32)>, FileError>;

fn listing_of(slot: &Slot<Result<Vec<FileInfo>, FileError>>) -> Option<ListingResult> {
    slot.take().map(|result| {
        result.map(|entries| {
            entries
                .into_iter()
                .map(|info| (info.name, info.size))
                .collect()
        })
    })
}

/// What a directory read's requester is given once the reader of a file read with the same
/// script was told `told`, after `accepted` bytes in all
fn listing_told(listing: &Listing, told: &[ReaderEvent], accepted: &[u8]) -> Option<ListingResult> {
    told.iter().find_map(|event| match event {
        ReaderEvent::Completed => Some(listing.parse(accepted)),
        ReaderEvent::Aborted(err) => Some(Err(*err)),
        ReaderEvent::Opened(_) | ReaderEvent::Block(..) => None,
    })
}

fn start(
    script: &Script,
    harness: &mut MasterHarness,
    reader: &RecordingReader,
) -> Option<Slot<Result<Vec<FileInfo>, FileError>>> {
    let credentials = script.auth.map(|_| credentials());
    if script.directory {
        return Some(harness.read_directory(NAME, script.config, credentials));
    }
    harness
        .read_file(NAME, script.config, reader.clone().into(), credentials)
        .unwrap();
    None
}

fn check(script: &Script) -> Result<(), TestCaseError> {
    let expected = script.expected();
    let mut master = quiet_association();
    let mut harness = master.begin();
    let reader = RecordingReader::default();
    let listing = start(script, &mut harness, &reader);

    let mut accepted = Vec::new();
    for (step, exchange) in expected.exchanges.iter().enumerate() {
        reader.set_action(if exchange.abort {
            FileAction::Abort
        } else {
            FileAction::Continue
        });
        harness.expect_write(&exchange.request);
        match &exchange.answer {
            Some(answer) => harness.process_response(answer),
            None => harness.advance(TIMEOUT),
        }
        match &listing {
            None => prop_assert_eq!(reader.pop(), exchange.told.clone(), "step {}", step),
            Some(slot) => {
                for event in &exchange.told {
                    if let ReaderEvent::Block(_, data) = event {
                        accepted.extend_from_slice(data);
                    }
                }
                let told = listing_told(&script.listing, &exchange.told, &accepted);
                prop_assert_eq!(listing_of(slot), told, "step {}", step);
            }
        }
    }

    let outcome = diagnosed(expected.outcome);
    prop_assert_eq!(
        harness.assoc_events.pop(),
        task_events(TaskType::FileRead, expected.first, outcome)
    );
    harness.expect_silence_for(TIMEOUT * 2);
    prop_assert_eq!(reader.pop(), vec![]);
    if let Some(slot) = &listing {
        prop_assert_eq!(listing_of(slot), None);
    }
    Ok(())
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
    /// any number of bytes up to 5 more than the data
    Any(usize),
}

#[derive(Copy, Clone, Debug)]
enum StatusHandle {
    Opened,
    Zero,
    Other,
}

#[derive(Copy, Clone, Debug)]
enum Number {
    Requested,
    Next,
    Previous,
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
    Status(FileStatus, StatusHandle),
    /// the planned block (an empty one after the final block), changed
    Block {
        wrong_handle: bool,
        number: Number,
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
}

#[derive(Clone, Debug)]
enum Abort {
    None,
    OnOpen,
    AtBlock(Index),
}

/// The choices a script is built from
#[derive(Clone, Debug)]
struct Plan {
    directory: bool,
    auth: Option<AuthAnswer>,
    open: OpenAnswer,
    handle: u32,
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
}

impl Plan {
    fn script(self) -> Script {
        let (content, listing) = match self.directory {
            true => {
                let listing = listing(self.len, &self.names, self.junk);
                (listing.bytes.clone(), listing)
            }
            false => {
                let content = (0..self.len)
                    .map(|i| u8::try_from(i % 251).unwrap())
                    .collect();
                (content, Listing::default())
            }
        };
        let blocks = self.blocks(content.len());
        let limit = match self.limit {
            Limit::Default => None,
            Limit::Prefix(index, delta) => {
                let end = blocks.get(index.index(blocks.len())).map_or(0, |b| b.1);
                Some(end.saturating_add_signed(isize::from(delta)))
            }
            Limit::Any(limit) => Some(limit),
        };
        let mut reads: Vec<Answer> = blocks
            .iter()
            .enumerate()
            .map(|(i, (start, end))| Answer::Block {
                handle: self.handle,
                number: u32::try_from(i).unwrap(),
                data: content[*start..*end].to_vec(),
            })
            .collect();
        match self.last {
            Last::Final => set_last(reads.last_mut()),
            Last::At(index) => {
                let at = index.index(reads.len());
                set_last(reads.get_mut(at));
            }
            Last::Missing => {}
            Last::EmptyAfter => reads.push(Answer::Block {
                handle: self.handle,
                number: u32::try_from(reads.len()).unwrap() | LAST,
                data: vec![],
            }),
        }
        if let Some((at, fault)) = self.fault.clone() {
            let at = match at {
                At::Early(index) => index.index((reads.len() + 1).min(3)),
                At::Anywhere(index) => index.index(reads.len() + 1),
            };
            self.apply(&mut reads, at, fault);
        }
        let abort_at = match self.abort {
            Abort::AtBlock(index) => Some(index.index(reads.len().max(1))),
            Abort::None | Abort::OnOpen => None,
        };
        Script {
            directory: self.directory,
            auth: self.auth,
            open: self.open,
            handle: self.handle,
            file_size: u32::try_from(content.len()).unwrap(),
            abort_on_open: matches!(self.abort, Abort::OnOpen),
            config: FileReadConfig {
                max_block_size: self.block_size,
                max_file_size: limit,
            },
            reads,
            abort_at,
            close: self.close,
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

    /// Replace the answer at `at`, which may be one past the end
    fn apply(&self, reads: &mut Vec<Answer>, at: usize, fault: Fault) {
        if at > reads.len() {
            return;
        }
        let (number, data) = match reads.get(at) {
            Some(Answer::Block { number, data, .. }) => (*number, data.clone()),
            _ => (u32::try_from(at).unwrap(), vec![]),
        };
        let answer = match fault {
            Fault::Silent => Answer::Silent,
            Fault::Status(status, handle) => Answer::Status {
                handle: match handle {
                    StatusHandle::Opened => self.handle,
                    StatusHandle::Zero => 0,
                    StatusHandle::Other => self.handle.wrapping_add(1),
                },
                number,
                status,
            },
            Fault::Block {
                wrong_handle,
                number: wrong,
                size,
            } => Answer::Block {
                handle: match wrong_handle {
                    true => self.handle.wrapping_add(1),
                    false => self.handle,
                },
                number: match wrong {
                    Number::Requested => number,
                    Number::Next => (number & LAST) | ((number + 1) & !LAST),
                    Number::Previous => {
                        (number & LAST) | ((number & !LAST).wrapping_sub(1) & !LAST)
                    }
                },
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
        let name_len = match left > 80 {
            true => usize::from(names[listing.entries.len() % names.len()]),
            false => left - 20,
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

/// A limit near the end of a planned block, any one up to `len` + 5, or none
fn limit(len: usize) -> impl Strategy<Value = Limit> {
    prop_oneof![
        1 => Just(Limit::Default),
        3 => (any::<Index>(), -1i8..=1).prop_map(|(index, delta)| Limit::Prefix(index, delta)),
        1 => (0..=len + 5).prop_map(Limit::Any),
    ]
}

/// No fault, or one at an answer up to one past the planned blocks, weighted `none` to `some`
fn fault(none: u32, some: u32) -> impl Strategy<Value = Option<(At, Fault)>> {
    let status = prop_oneof![
        Just(FileStatus::Success),
        Just(FileStatus::BlockSeq),
        Just(FileStatus::Fatal),
        Just(FileStatus::Other(10)),
    ];
    let handle = prop_oneof![
        Just(StatusHandle::Opened),
        Just(StatusHandle::Zero),
        Just(StatusHandle::Other),
    ];
    let number = prop_oneof![Just(Number::Next), Just(Number::Previous)];
    let size = prop_oneof![
        2 => Just(BlockSize::TooLong(64)),
        1 => Just(BlockSize::TooLong(0)),
        1 => Just(BlockSize::Empty),
    ];
    // one wrong field, or two, so that the order of the checks matters
    let block = prop_oneof![
        1 => Just((true, Number::Requested, BlockSize::Planned)),
        1 => number.clone().prop_map(|number| (false, number, BlockSize::Planned)),
        2 => size.clone().prop_map(|size| (false, Number::Requested, size)),
        2 => number.clone().prop_map(|number| (true, number, BlockSize::Planned)),
        2 => (number, size).prop_map(|(number, size)| (false, number, size)),
    ];
    let fault = prop_oneof![
        1 => Just(Fault::Silent),
        2 => (status, handle).prop_map(|(status, handle)| Fault::Status(status, handle)),
        4 => block.prop_map(|(wrong_handle, number, size)| Fault::Block {
            wrong_handle,
            number,
            size
        }),
    ];
    let at = prop_oneof![
        any::<Index>().prop_map(At::Early),
        any::<Index>().prop_map(At::Anywhere),
    ];
    prop_oneof![
        none => Just(None),
        some => (at, fault).prop_map(Some),
    ]
}

fn file_abort() -> impl Strategy<Value = Abort> {
    prop_oneof![
        15 => Just(Abort::None),
        1 => Just(Abort::OnOpen),
        4 => any::<Index>().prop_map(Abort::AtBlock),
    ]
}

fn handle() -> impl Strategy<Value = u32> {
    prop_oneof![Just(0xDEAD_CAFE), any::<u32>()]
}

fn file_plan() -> impl Strategy<Value = Plan> {
    (1u16..=8, 0usize..=48)
        .prop_flat_map(|(block_size, len)| {
            (
                (auth(), open(), handle(), close()),
                (sizes(), last(6), limit(len), fault(1, 3), file_abort()),
                Just((block_size, len)),
            )
        })
        .prop_map(
            |(
                (auth, open, handle, close),
                (sizes, last, limit, fault, abort),
                (block_size, len),
            )| {
                Plan {
                    directory: false,
                    auth,
                    open,
                    handle,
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
                }
            },
        )
}

/// A listing near the default limit in large blocks, or a short one in small blocks under a
/// limit near a block's end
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
        .prop_flat_map(|(block_size, len)| (Just(block_size), Just(len), limit(len)));
    prop_oneof![2 => default, 1 => configured]
}

fn directory_plan() -> impl Strategy<Value = Plan> {
    (
        (auth(), open(), handle(), close()),
        (directory_sizes(), sizes(), last(16), fault(2, 1)),
        (
            prop::collection::vec(1u8..=40, 1..=8),
            prop::bool::weighted(0.1),
        ),
    )
        .prop_map(
            |(
                (auth, open, handle, close),
                ((block_size, len, limit), sizes, last, fault),
                (names, junk),
            )| Plan {
                directory: true,
                auth,
                open,
                handle,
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
            },
        )
}

proptest! {
    #![proptest_config(proptest_config(96))]

    #[test]
    fn file_reads_follow_the_transfer_model(plan in file_plan()) {
        check(&plan.script())?;
    }
}

proptest! {
    #![proptest_config(proptest_config(32))]

    #[test]
    fn directory_reads_follow_the_transfer_model(plan in directory_plan()) {
        check(&plan.script())?;
    }
}
