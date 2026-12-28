// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! One task against a generated stream of answers and noise, checked step by step against a model
//! of what the master writes, reports and delivers, and how the task ends. The model is written
//! from the rules rather than from `task.rs`, so it is an independent oracle, and it builds the
//! errors it expects directly rather than through the master's conversions. For a fragment that
//! breaks one rule it expects the one error; where a fragment breaks several and no rule says which
//! the master reports, it accepts any of them. The FIR, FIN and CON checks come before the
//! fragment is processed, so a fragment that breaks one of those fails for it, whatever its objects
//! and IIN; one that breaks both the FIR rule and the FIN and CON rule may fail for either, and so
//! may a response that is rejected and whose objects are wrong. A fragment without FIR while a task
//! awaits its first is discarded. Each request the master writes is compared with its function,
//! sequence number and objects, which the model takes from the arguments the task was requested
//! with, and a control's echo is built from those objects.
//!
//! `read_tasks_match_the_model` covers a user read and the startup integrity scan;
//! `non_read_tasks_match_the_model` covers controls (direct and select-before-operate), cold
//! restart, the empty-response and deadband writes, and the five single-request file tasks. The
//! answers mix sequence numbers, FIR, FIN, CON, the restart and request-error bits and a few kinds
//! of objects, a control's echo with another index among them, with unsolicited responses from the
//! outstation, another outstation and an unknown address, malformed fragments and silence in
//! between. A tenth of the read cases are a response of 17 to 20 fragments, so their sequence
//! numbers wrap from 15 to 0, with a repeat of the fragment with 15 before the one with 0, which
//! sometimes has FIR; it ends with its last fragment or a malformed fragment from the outstation.
//! Another tenth start with two to four unsolicited responses from one outstation with the same
//! header, whose objects change or repeat exactly, sometimes an analog event whose value alone
//! changes. A tenth of the other cases are a select-before-operate whose SELECT and OPERATE are
//! answered at once, each with the control's echo or an echo with another index.
//!
//! Not covered: time synchronization and directory reads, which take several requests, and a read
//! handler that aborts a read, whose generated histories are in `read_abort_model.rs` and examples
//! in `read_abort.rs`. Several outcomes are reached in
//! only part of the runs, such as a read fragment that breaks both the FIR rule and the FIN and CON
//! rule, and a response that is both rejected and malformed. So the per-kind tables in
//! `outcomes.rs` and the duplicate pins in `unsolicited.rs` stay, and fixed cases below check that
//! the model accepts either error in those two cases, and pin the wrap of a 17-fragment read, FIR
//! on the fragment after the wrap and a malformed fragment in the middle of a read.
//!
//! The cases run on the synchronous core harness, which polls the core after every input and at
//! each deadline it returns. Every input is followed by a wait on the test clock. Waits are
//! multiples of [`TICK`] and the response timeout isn't, so no input arrives at the instant a
//! deadline expires. Once the task ends, a read requested through the API shows which
//! sequence number the association continues from.
//!
//! Then the session ends with that read unanswered, or queued behind clearing the restart, and its
//! requester is told there's no connection; another session begins. The model expects the
//! association to forget the startup integrity scan, which starts again, and the unsolicited
//! fragments it accepted, which are sent again and accepted as new, and to accept no unsolicited
//! data from the outstation until the scan completes, and then to accept it. It also expects the
//! keep-alive, which the association has, to be due one period after the outstation's last
//! fragment that is a response, from either session: the master's deadline as the session begins
//! is the keep-alive's, unless the scan started again, and the next session ends with each kind of
//! malformed fragment from the outstation and a wait until the keep-alive's link status request.
//!
//! What only dnp3's Tokio I/O loop does is pinned over the real link and transport in
//! `link_frames.rs`: that it reads each fragment as it arrives, even one a task ignores, and that
//! handle messages processed while a task waits neither end the task nor move its deadline.

use crate::master::tests::harness::OTHER;
use core::time::Duration;

use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

use crate::app::{
    ControlField, FunctionCode, Iin, Iin1, Iin2, ObjectParseError, Period, RetryStrategy, Sequence,
};
use crate::link::EndpointAddress;
use crate::master::association::AssociationConfig;
use crate::master::error::{
    CommandError, CommandErrorDetail, CommandResponseError, TaskError, TaskErrorDetail,
};
use crate::master::session::core_harness::{
    MasterHarness, TestMaster, Transmission, create_association_with_time,
};
use crate::master::tests::harness::requests::{
    analog_event, analog_static, class_0_request, clear_restart_iin, response,
};
use crate::master::tests::harness::{AssocInfoEvent, Entry, Log, ReadEvent, TestApp, TestTime};
use crate::master::tests::outcomes::{Kind, MALFORMED, OUTSTATION, Pending, Reply, UNKNOWN};
use crate::master::{Classes, ReadType, TaskType};
use crate::util::end::EndReason;
use crate::util::test_support::Sent;

/// The response timeout the harness configures, in milliseconds
const TIMEOUT: u64 = 1000;
/// Every wait is a multiple of this many milliseconds, and [`TIMEOUT`] isn't
const TICK: u64 = 7;
/// A wait longer than a response timeout, which ends any task still waiting
const FINAL_WAIT: u64 = 143 * TICK;
/// The keep-alive period of the association under test, in milliseconds, longer than any case
/// runs before its session ends
const KEEP_ALIVE: u64 = 60_000;

const RESTART: u8 = 0x80;

const fn millis(ms: u64) -> Duration {
    Duration::from_millis(ms)
}
const BAD_REQUEST_ERRORS: u8 = 0x07;

/// The task under test
#[derive(Copy, Clone, Debug)]
enum Task {
    /// a task requested through the API
    User(Kind),
    /// the automatic integrity scan at startup
    StartupIntegrity,
}

impl Task {
    fn task_type(self) -> TaskType {
        match self {
            Task::User(kind) => kind.task_type(),
            Task::StartupIntegrity => TaskType::StartupIntegrity,
        }
    }

    fn function(self) -> FunctionCode {
        match self {
            Task::User(kind) => kind.function(),
            Task::StartupIntegrity => FunctionCode::Read,
        }
    }

    fn is_read(self) -> bool {
        matches!(self, Task::User(Kind::Read) | Task::StartupIntegrity)
    }

    fn read_type(self) -> ReadType {
        match self {
            Task::StartupIntegrity => ReadType::StartupIntegrity,
            Task::User(_) => ReadType::SinglePoll,
        }
    }

    /// A read the user asked for fails if the outstation reported a request error and returned no
    /// values; the startup integrity scan completes anyway
    fn fails_without_data(self) -> bool {
        matches!(self, Task::User(_))
    }

    /// Unsolicited responses with data are accepted only after the startup integrity scan
    fn accepts_unsolicited_data(self) -> bool {
        matches!(self, Task::User(_))
    }

    /// True if a correct response is a control echo, and a wrong one fails as a command
    fn is_command(self) -> bool {
        matches!(
            self,
            Task::User(Kind::DirectOperate | Kind::SelectBeforeOperate)
        )
    }

    /// The objects of the task's request, and of an OPERATE after a SELECT
    fn request_objects(self) -> Vec<u8> {
        match self {
            Task::User(kind) => kind.request_objects(),
            Task::StartupIntegrity => class_0_objects(),
        }
    }
}

/// The objects of a class 0 read
fn class_0_objects() -> Vec<u8> {
    class_0_request(Sequence::new(0))[2..].to_vec()
}

/// The objects of the write that clears the restart bit
fn clear_restart_objects() -> Vec<u8> {
    clear_restart_iin(Sequence::new(0))[2..].to_vec()
}

/// A failure of malformed objects
const MALFORMED_OBJECTS: TaskErrorDetail =
    TaskErrorDetail::MalformedResponse(ObjectParseError::InsufficientBytes);

#[derive(Copy, Clone, Debug, PartialEq)]
enum Source {
    Outstation,
    /// another outstation, with its own association
    Other,
    /// an address without an association
    Unknown,
}

impl Source {
    fn address(self) -> EndpointAddress {
        match self {
            Source::Outstation => OUTSTATION,
            Source::Other => OTHER,
            Source::Unknown => UNKNOWN,
        }
    }

    fn index(self) -> usize {
        match self {
            Source::Outstation => 0,
            Source::Other => 1,
            Source::Unknown => 2,
        }
    }
}

/// The objects of a fragment. Reads and unsolicited responses use the measurement kinds; other
/// tasks use `Correct`, `Unexpected` and `Malformed`.
#[derive(Copy, Clone, Debug, PartialEq)]
enum Objects {
    None,
    /// one analog input event (g32v2) with the value 7
    AnalogEvent,
    /// the same event with the value 8
    AnalogEventChanged,
    /// one static analog input (g30v2)
    AnalogStatic,
    /// a common time of occurrence, then a binary input event with relative time
    CtoRelative,
    /// a binary input event with relative time and no common time of occurrence before it
    RelativeWithoutCto,
    /// an object header cut short after its group
    Malformed,
    /// the objects the task expects
    Correct,
    /// objects that parse, but that the task doesn't expect
    Unexpected,
    /// a control's echo with another index, or for any other task, [`Objects::Unexpected`]
    ChangedIndex,
}

/// What a read or unsolicited response delivers, and how the handler sees it
#[derive(Copy, Clone, Debug, PartialEq)]
enum Measurement {
    Analog,
    Binary,
}

/// What the master can make of a read or unsolicited fragment's objects
#[derive(Copy, Clone, Debug, PartialEq)]
enum Content {
    Valid(Option<Measurement>),
    Malformed,
    RelativeWithoutCto,
}

impl Objects {
    fn content(self) -> Content {
        match self {
            Objects::None | Objects::Correct | Objects::Unexpected | Objects::ChangedIndex => {
                Content::Valid(None)
            }
            Objects::AnalogEvent | Objects::AnalogEventChanged | Objects::AnalogStatic => {
                Content::Valid(Some(Measurement::Analog))
            }
            Objects::CtoRelative => Content::Valid(Some(Measurement::Binary)),
            Objects::RelativeWithoutCto => Content::RelativeWithoutCto,
            Objects::Malformed => Content::Malformed,
        }
    }

    fn measurement_bytes(self) -> Vec<u8> {
        match self {
            Objects::None | Objects::Correct | Objects::Unexpected | Objects::ChangedIndex => {
                vec![]
            }
            Objects::AnalogEvent => analog_event(0x01, 7).to_vec(),
            Objects::AnalogEventChanged => analog_event(0x01, 8).to_vec(),
            Objects::AnalogStatic => analog_static(0x01, 7).to_vec(),
            Objects::CtoRelative => vec![
                51, 1, 0x07, 1, 0, 0, 0, 0, 0, 0, 2, 3, 0x17, 1, 0, 0x81, 0x10, 0x00,
            ],
            Objects::RelativeWithoutCto => vec![2, 3, 0x17, 1, 0, 0x81, 0x10, 0x00],
            Objects::Malformed => vec![0x01],
        }
    }
}

/// What a non-read task can make of a response's objects
#[derive(Copy, Clone, Debug, PartialEq)]
enum Reaction {
    Correct,
    Unexpected,
    Malformed,
    /// a control's echo with another index
    ChangedIndex,
}

impl Reaction {
    fn of(objects: Objects) -> Self {
        match objects {
            Objects::Correct => Reaction::Correct,
            Objects::Malformed => Reaction::Malformed,
            Objects::ChangedIndex => Reaction::ChangedIndex,
            Objects::None
            | Objects::AnalogEvent
            | Objects::AnalogEventChanged
            | Objects::AnalogStatic
            | Objects::CtoRelative
            | Objects::RelativeWithoutCto
            | Objects::Unexpected => Reaction::Unexpected,
        }
    }

    /// The objects of a response to `task`, a task other than a read
    fn bytes(self, task: Task) -> Vec<u8> {
        let Task::User(kind) = task else {
            return vec![];
        };
        match self {
            // a control's response echoes the objects the control was requested with
            Reaction::Correct if task.is_command() => task.request_objects(),
            Reaction::Correct => kind.first_response(&[])[4..].to_vec(),
            // the CROB's index, 3, with a high byte: 259
            Reaction::ChangedIndex if task.is_command() => {
                let mut echo = task.request_objects();
                echo[6] = 1;
                echo
            }
            // a task that expects objects gets none, and one that expects none gets a time delay
            Reaction::Unexpected | Reaction::ChangedIndex => match kind {
                Kind::EmptyResponse | Kind::DeadBands | Kind::TimeSync => {
                    vec![52, 1, 0x07, 1, 0x02, 0x00]
                }
                _ => vec![],
            },
            Reaction::Malformed => vec![0x01],
        }
    }
}

#[derive(Copy, Clone, Debug)]
enum SeqChoice {
    /// the sequence number the master expects
    Expected,
    /// the one before it, as a repeat of the previous fragment has
    Previous,
    /// the one after it
    Next,
}

#[derive(Copy, Clone, Debug)]
enum Fir {
    /// set on the first fragment of a response only
    Proper,
    Flipped,
}

/// A solicited response fragment for the task's current request
#[derive(Copy, Clone, Debug)]
struct Answer {
    source: Source,
    seq: SeqChoice,
    fir: Fir,
    fin: bool,
    con: bool,
    restart: bool,
    iin2: u8,
    objects: Objects,
}

#[derive(Copy, Clone, Debug)]
struct Unsolicited {
    source: Source,
    seq: u8,
    con: bool,
    restart: bool,
    objects: Objects,
    /// send the last unsolicited fragment from this source again, if there is one
    repeat: bool,
}

impl Unsolicited {
    fn bytes(self) -> Vec<u8> {
        let iin1 = if self.restart { RESTART } else { 0 };
        response(
            ControlField {
                fir: true,
                fin: true,
                con: self.con,
                uns: true,
                seq: Sequence::new(self.seq),
            },
            Iin::new(Iin1::new(iin1), Iin2::default()),
            &self.objects.measurement_bytes(),
        )
    }
}

#[derive(Copy, Clone, Debug)]
enum Input {
    Answer(Answer),
    Unsolicited(Unsolicited),
    /// a fragment that isn't a valid response, one of [`MALFORMED`]
    Malformed(Source, usize),
    Silence,
}

#[derive(Copy, Clone, Debug)]
struct Step {
    input: Input,
    /// milliseconds to wait after the input
    wait: u64,
}

fn next_seq(seq: u8) -> u8 {
    seq.wrapping_add(1) & 0x0F
}

fn previous_seq(seq: u8) -> u8 {
    seq.wrapping_add(15) & 0x0F
}

/// What the master wrote
#[derive(Clone, Debug, PartialEq)]
enum Write {
    /// a request to the outstation with FIR and FIN, its function code, sequence number and
    /// objects
    Request(FunctionCode, u8, Vec<u8>),
    /// a solicited confirm to the outstation, and its sequence number
    Confirm(u8),
    /// an unsolicited confirm, the outstation it went to and its sequence number
    UnsolicitedConfirm(EndpointAddress, u8),
    /// anything else, where it went, and the fragment, or none for a link status request
    Other(EndpointAddress, Option<Vec<u8>>),
}

impl Write {
    fn classify(to: EndpointAddress, sent: &Sent) -> Self {
        let Sent::Fragment(bytes) = sent else {
            return Write::Other(to, None);
        };
        if let [control, function, rest @ ..] = bytes.as_slice() {
            let seq = control & 0x0F;
            let to_outstation = to == OUTSTATION;
            match (control & 0xF0, FunctionCode::try_from(*function).ok()) {
                (0xD0, Some(FunctionCode::Confirm)) if rest.is_empty() => {
                    return Write::UnsolicitedConfirm(to, seq);
                }
                (0xC0, Some(FunctionCode::Confirm)) if rest.is_empty() && to_outstation => {
                    return Write::Confirm(seq);
                }
                (0xC0, Some(function)) if function != FunctionCode::Confirm && to_outstation => {
                    return Write::Request(function, seq, rest.to_vec());
                }
                _ => {}
            }
        }
        Write::Other(to, Some(bytes.clone()))
    }
}

/// Everything observable after one step
#[derive(Clone, Debug, Default, PartialEq)]
struct StepObs {
    writes: Vec<Write>,
    /// read handler callbacks of the association under test
    main: Vec<ReadEvent>,
    /// association information callbacks of the association under test
    info: Vec<AssocInfoEvent>,
    /// callbacks of the other outstation's association
    other: Vec<Entry>,
}

/// Why the task failed
#[derive(Copy, Clone, Debug, PartialEq)]
enum Failure {
    Task(TaskErrorDetail),
    /// a command whose response doesn't echo the request: its requester gets the error, and the
    /// application unexpected response headers
    Command(CommandResponseError),
}

impl Failure {
    fn event(self, task: Task) -> AssocInfoEvent {
        let err = match self {
            Failure::Task(err) => err,
            Failure::Command(_) => TaskErrorDetail::UnexpectedResponseHeaders,
        };
        AssocInfoEvent::TaskFailure(task.task_type(), TaskError(err))
    }

    fn reply(self, kind: Kind) -> Reply {
        match self {
            Failure::Task(err) => kind.failed(err),
            Failure::Command(err) => {
                Reply::Command(Err(CommandError(CommandErrorDetail::Response(err))))
            }
        }
    }
}

/// How the task ended
#[derive(Clone, Debug, PartialEq)]
enum End {
    /// with the sequence number of the last response
    Success(u8),
    /// for one of these, which all apply: a fragment can break several rules, and no rule says
    /// which one the master reports
    Failure(Vec<Failure>),
}

impl End {
    fn failure(err: TaskErrorDetail) -> Self {
        End::Failure(vec![Failure::Task(err)])
    }

    /// The application's callback for the end, with the first failure that applies
    fn event(&self, task: Task) -> AssocInfoEvent {
        match self {
            End::Success(seq) => {
                AssocInfoEvent::TaskSuccess(task.task_type(), task.function(), Sequence::new(*seq))
            }
            End::Failure(failures) => failures[0].event(task),
        }
    }

    fn reply(&self, kind: Kind) -> Reply {
        match self {
            End::Success(_) => kind.ok(),
            End::Failure(failures) => failures[0].reply(kind),
        }
    }
}

/// How and when the task ended, and what a read requested next through the API then writes
#[derive(Clone, Debug)]
struct Ending {
    end: End,
    time: u64,
    probe: StepObs,
}

/// The expected outcome of a step: what's observed, and how the task ended in it, if it did
#[derive(Clone, Debug)]
struct Expected {
    obs: StepObs,
    ending: Option<Ending>,
}

impl Expected {
    /// The outcome with the one failure, of those that apply, that the master reported in
    /// `observed`, or the first if it reported none of them
    fn chosen(&self, observed: &StepObs, task: Task) -> Self {
        let mut chosen = self.clone();
        let Some(Ending {
            end: End::Failure(failures),
            ..
        }) = &mut chosen.ending
        else {
            return chosen;
        };
        let first = failures[0].event(task);
        let Some(reported) = failures
            .iter()
            .copied()
            .find(|failure| observed.info.contains(&failure.event(task)))
        else {
            return chosen;
        };
        *failures = vec![reported];
        if let Some(event) = chosen.obs.info.iter_mut().find(|event| **event == first) {
            *event = reported.event(task);
        }
        chosen
    }
}

enum State {
    Read {
        first: bool,
        seq: u8,
        deadline: u64,
        /// IIN2 request errors of every fragment
        errors: u8,
        /// IIN1 of the last fragment
        iin1: u8,
        values: bool,
    },
    Response {
        /// the select of a select-before-operate was answered
        operating: bool,
        seq: u8,
        deadline: u64,
    },
    Done,
}

/// What the master should do, written from the rules rather than the code
struct Model {
    task: Task,
    now: u64,
    /// the sequence number of the association's next request
    next_seq: u8,
    state: State,
    /// a fragment the master processed reported the restart IIN bit, even if the master then
    /// rejected the fragment. Fragments it ignores don't count: another outstation's, a response
    /// to another request, or a solicited fragment that breaks the FIR, FIN or CON rules
    restart: bool,
    /// the last unsolicited fragment accepted from the outstation and from the other one
    accepted: [Option<Unsolicited>; 2],
    /// when the last fragment that is a response came from the outstation, or the clock started:
    /// the keep-alive is due [`KEEP_ALIVE`] after it. A fragment that isn't a response isn't link
    /// activity
    last_activity: u64,
    /// the sequence number of the startup integrity scan the next session starts, until it's
    /// answered
    scan: Option<u8>,
    /// the startup integrity scan of the next session completed, so the outstation's unsolicited
    /// data is accepted
    scanned: bool,
    /// the last unsolicited fragment sent from each source
    sent: [Option<Unsolicited>; 3],
    obs: StepObs,
    /// how the task ended in this step, if it did, and when
    end: Option<End>,
    end_time: u64,
}

impl Model {
    fn new(task: Task) -> Self {
        let state = if task.is_read() {
            State::Read {
                first: true,
                seq: 0,
                deadline: TIMEOUT,
                errors: 0,
                iin1: 0,
                values: false,
            }
        } else {
            State::Response {
                operating: false,
                seq: 0,
                deadline: TIMEOUT,
            }
        };
        let obs = StepObs {
            writes: vec![Write::Request(task.function(), 0, task.request_objects())],
            info: vec![AssocInfoEvent::TaskStart(
                task.task_type(),
                task.function(),
                Sequence::new(0),
            )],
            ..StepObs::default()
        };
        Self {
            task,
            now: 0,
            next_seq: 1,
            state,
            restart: false,
            accepted: [None, None],
            last_activity: 0,
            scan: None,
            scanned: false,
            sent: [None, None, None],
            obs,
            end: None,
            end_time: 0,
        }
    }

    fn done(&self) -> bool {
        matches!(self.state, State::Done)
    }

    fn deadline(&self) -> Option<u64> {
        match self.state {
            State::Read { deadline, .. } | State::Response { deadline, .. } => Some(deadline),
            State::Done => None,
        }
    }

    fn saw_restart(&mut self, restart: bool) {
        self.restart |= restart;
    }

    fn end(&mut self, end: End) {
        self.state = State::Done;
        self.end = Some(end);
        self.end_time = self.now;
    }

    /// How long to wait after an input: the step's wait, but no more than a short while after the
    /// task ends, so that nothing the end leads to, such as clearing a restart, times out in the step
    fn wait(&self, wait: u64) -> u64 {
        match self.deadline() {
            None => TICK,
            Some(deadline) => wait.min(deadline.saturating_sub(self.now).saturating_add(TICK)),
        }
    }

    /// If a wait reaches the deadline, the part of it that ends a millisecond before
    fn before_deadline(&self, wait: u64) -> Option<u64> {
        let remaining = self.deadline()?.saturating_sub(self.now);
        (remaining <= wait).then(|| remaining.saturating_sub(1))
    }

    /// Wait, ending the task if its deadline passes
    fn advance(&mut self, wait: u64) {
        let until = self.now.saturating_add(wait);
        if let Some(deadline) = self.deadline() {
            if deadline <= until {
                self.now = deadline;
                self.end(End::failure(TaskErrorDetail::ResponseTimeout));
            }
        }
        self.now = until;
    }

    /// What ending the session with the request after the task unanswered does: that request
    /// fails, and the read requested after it, if clearing the restart went first, is dropped
    /// from the queue without starting
    fn end_session(&mut self) -> StepObs {
        let task_type = if self.restart {
            TaskType::ClearRestartBit
        } else {
            TaskType::UserRead
        };
        StepObs {
            info: vec![AssocInfoEvent::TaskFailure(
                task_type,
                TaskError(TaskErrorDetail::Disconnected),
            )],
            ..StepObs::default()
        }
    }

    /// What beginning the next session does: the association forgets the unsolicited fragments
    /// it accepted, and the startup integrity scan, which starts again. Its request follows the
    /// request after the task.
    fn begin_session(&mut self) -> StepObs {
        self.accepted = [None, None];
        let mut obs = StepObs::default();
        if let Task::StartupIntegrity = self.task {
            let seq = next_seq(self.next_seq);
            obs.writes
                .push(Write::Request(FunctionCode::Read, seq, class_0_objects()));
            obs.info.push(AssocInfoEvent::TaskStart(
                TaskType::StartupIntegrity,
                FunctionCode::Read,
                Sequence::new(seq),
            ));
            self.scan = Some(seq);
        }
        obs
    }

    /// The master's next deadline once the next session begins: the startup integrity scan's
    /// response timeout, if the scan started again, or the keep-alive
    fn next_deadline(&self) -> u64 {
        match self.scan {
            Some(_) => self.now.saturating_add(TIMEOUT),
            None => self.last_activity.saturating_add(KEEP_ALIVE),
        }
    }

    /// The response that completes the startup integrity scan the next session started, if it
    /// did: one fragment without objects
    fn answer_scan(&mut self) -> Option<Vec<u8>> {
        let seq = self.scan.take()?;
        self.scanned = true;
        self.last_activity = self.now;
        self.obs
            .main
            .extend(delivery(ReadType::StartupIntegrity, None));
        self.obs.info.push(AssocInfoEvent::TaskSuccess(
            TaskType::StartupIntegrity,
            FunctionCode::Read,
            Sequence::new(seq),
        ));
        Some(response(
            ControlField::response(Sequence::new(seq), true, true, false),
            Iin::default(),
            &[],
        ))
    }

    /// The expected outcome of the step that just ended
    fn take_step(&mut self) -> Expected {
        let mut obs = core::mem::take(&mut self.obs);
        let Some(end) = self.end.take() else {
            return Expected { obs, ending: None };
        };
        // the restart is cleared once the task ends
        let clear = self.restart;
        // the next request follows the task's last request
        let (task_type, function, objects) = if clear {
            (
                TaskType::ClearRestartBit,
                FunctionCode::Write,
                clear_restart_objects(),
            )
        } else {
            (TaskType::UserRead, FunctionCode::Read, class_0_objects())
        };
        obs.info.push(end.event(self.task));
        let next = StepObs {
            writes: vec![Write::Request(function, self.next_seq, objects)],
            info: vec![AssocInfoEvent::TaskStart(
                task_type,
                function,
                Sequence::new(self.next_seq),
            )],
            ..StepObs::default()
        };
        // clearing the restart starts at once, and the read waits for its response
        let probe = if clear {
            obs.writes.extend(next.writes);
            obs.info.extend(next.info);
            StepObs::default()
        } else {
            next
        };
        Expected {
            obs,
            ending: Some(Ending {
                end,
                time: self.end_time,
                probe,
            }),
        }
    }

    /// Apply an input, returning the fragment to send and where it comes from
    fn input(&mut self, input: Input) -> Option<(EndpointAddress, Vec<u8>)> {
        match input {
            Input::Silence => None,
            Input::Malformed(source, which) => {
                if source == Source::Outstation {
                    self.end(End::failure(TaskErrorDetail::MalformedHeader));
                }
                let bytes = MALFORMED.get(which).copied().unwrap_or_default();
                Some((source.address(), bytes.to_vec()))
            }
            Input::Unsolicited(unsolicited) => {
                if unsolicited.source == Source::Outstation {
                    self.last_activity = self.now;
                }
                let mut unsolicited = match self.sent[unsolicited.source.index()] {
                    Some(last) if unsolicited.repeat => last,
                    _ => unsolicited,
                };
                if unsolicited.source != Source::Outstation {
                    unsolicited.restart = false;
                }
                self.sent[unsolicited.source.index()] = Some(unsolicited);
                let bytes = unsolicited.bytes();
                self.unsolicited(unsolicited, &bytes);
                Some((unsolicited.source.address(), bytes))
            }
            Input::Answer(answer) => {
                if answer.source == Source::Outstation {
                    self.last_activity = self.now;
                }
                let bytes = self.answer(answer);
                Some((answer.source.address(), bytes))
            }
        }
    }

    fn unsolicited(&mut self, unsolicited: Unsolicited, bytes: &[u8]) {
        let accepted = match unsolicited.source {
            Source::Unknown => return,
            Source::Outstation => &self.accepted[0],
            Source::Other => &self.accepted[1],
        };
        let restart = unsolicited.restart;
        let seq = Sequence::new(unsolicited.seq);
        let content = unsolicited.objects.content();
        let null = unsolicited.objects.measurement_bytes().is_empty();
        let is_duplicate = accepted.map(Unsolicited::bytes).as_deref() == Some(bytes);

        // the IIN of an unsolicited response from an association is acted on even if the response
        // is a duplicate, comes before the startup integrity scan, or has objects it can't process
        self.saw_restart(restart);
        if unsolicited.source == Source::Outstation
            && !(self.task.accepts_unsolicited_data() || self.scanned || null)
        {
            return;
        }
        if is_duplicate {
            self.record_unsolicited(unsolicited.source, AssocInfoEvent::Unsolicited(true, seq));
            if unsolicited.con {
                self.obs.writes.push(Write::UnsolicitedConfirm(
                    unsolicited.source.address(),
                    unsolicited.seq,
                ));
            }
            return;
        }
        let Content::Valid(measurement) = content else {
            // neither processed nor confirmed, and not remembered
            return;
        };
        match unsolicited.source {
            Source::Outstation => {
                self.accepted[0] = Some(unsolicited);
                self.obs
                    .main
                    .extend(delivery(ReadType::Unsolicited, measurement));
            }
            Source::Other => {
                self.accepted[1] = Some(unsolicited);
                self.obs.other.extend(
                    delivery(ReadType::Unsolicited, measurement)
                        .into_iter()
                        .map(Entry::Read),
                );
            }
            Source::Unknown => {}
        }
        self.record_unsolicited(unsolicited.source, AssocInfoEvent::Unsolicited(false, seq));
        if unsolicited.con {
            self.obs.writes.push(Write::UnsolicitedConfirm(
                unsolicited.source.address(),
                unsolicited.seq,
            ));
        }
    }

    fn record_unsolicited(&mut self, source: Source, event: AssocInfoEvent) {
        match source {
            Source::Outstation => self.obs.info.push(event),
            Source::Other => self.obs.other.push(Entry::Info(event)),
            Source::Unknown => {}
        }
    }

    fn answer(&mut self, answer: Answer) -> Vec<u8> {
        let (expected, proper_fir) = match self.state {
            State::Read { first, seq, .. } => (seq, first),
            State::Response { seq, .. } => (seq, true),
            State::Done => (self.next_seq, true),
        };
        let seq = match answer.seq {
            SeqChoice::Expected => expected,
            SeqChoice::Previous => previous_seq(expected),
            SeqChoice::Next => next_seq(expected),
        };
        let fir = match answer.fir {
            Fir::Proper => proper_fir,
            Fir::Flipped => !proper_fir,
        };
        let iin1 = if answer.restart { RESTART } else { 0 };
        let objects = if self.task.is_read() {
            answer.objects.measurement_bytes()
        } else {
            Reaction::of(answer.objects).bytes(self.task)
        };
        let bytes = response(
            ControlField::response(Sequence::new(seq), fir, answer.fin, answer.con),
            Iin::new(Iin1::new(iin1), Iin2::new(answer.iin2)),
            &objects,
        );

        // responses from other addresses are no concern of this task
        if answer.source != Source::Outstation {
            return bytes;
        }
        // nor are responses to other requests, whose IIN may be stale
        if seq != expected {
            return bytes;
        }
        // nor is a fragment without FIR before the first: it continues an earlier response
        if !fir && proper_fir {
            return bytes;
        }
        if self.task.is_read() {
            self.read_fragment(answer, seq, fir, iin1);
        } else {
            self.response(answer, seq, iin1);
        }
        bytes
    }

    fn read_fragment(&mut self, answer: Answer, seq: u8, fir: bool, iin1: u8) {
        let State::Read {
            first,
            errors,
            values,
            ..
        } = self.state
        else {
            return;
        };
        // the FIR, FIN and CON rules are checked before the fragment is processed
        let mut broken = vec![];
        if fir && !first {
            broken.push(Failure::Task(TaskErrorDetail::UnexpectedFir));
        }
        if !answer.fin && !answer.con {
            broken.push(Failure::Task(TaskErrorDetail::NonFinWithoutCon));
        }
        if !broken.is_empty() {
            self.end(End::Failure(broken));
            return;
        }

        // the IIN of the response is acted on even if its objects are rejected
        self.saw_restart(answer.restart);
        let fault = match answer.objects.content() {
            Content::Valid(measurement) => Ok(measurement),
            Content::Malformed => Err(MALFORMED_OBJECTS),
            Content::RelativeWithoutCto => Err(TaskErrorDetail::UnexpectedResponseHeaders),
        };
        let measurement = match fault {
            Ok(measurement) => measurement,
            Err(err) => {
                let mut failures = vec![Failure::Task(err)];
                // the last fragment of a read without values reports a request error too
                let errors = errors | answer.iin2 & BAD_REQUEST_ERRORS;
                if answer.fin && errors != 0 && !values && self.task.fails_without_data() {
                    failures.push(Failure::Task(TaskErrorDetail::RejectedByIin2(Iin::new(
                        Iin1::new(iin1),
                        Iin2::new(errors),
                    ))));
                }
                self.end(End::Failure(failures));
                return;
            }
        };

        self.obs
            .main
            .extend(delivery(self.task.read_type(), measurement));
        if answer.con {
            self.obs.writes.push(Write::Confirm(seq));
        }

        let fails_without_data = self.task.fails_without_data();
        let now = self.now;
        let State::Read {
            first,
            seq: expected,
            deadline,
            errors,
            iin1: last_iin1,
            values,
        } = &mut self.state
        else {
            return;
        };
        *errors |= answer.iin2 & BAD_REQUEST_ERRORS;
        *last_iin1 = iin1;
        *values |= measurement.is_some();

        if answer.fin {
            let end = if *errors == 0 || *values || !fails_without_data {
                End::Success(seq)
            } else {
                End::failure(TaskErrorDetail::RejectedByIin2(Iin::new(
                    Iin1::new(*last_iin1),
                    Iin2::new(*errors),
                )))
            };
            self.end(end);
        } else {
            // the next fragment has the next sequence number, and its own response timeout; it
            // isn't a request, so the next request still follows this read's (rule 14)
            *first = false;
            *expected = next_seq(*expected);
            *deadline = now.saturating_add(TIMEOUT);
        }
    }

    fn response(&mut self, answer: Answer, seq: u8, iin1: u8) {
        let State::Response { operating, .. } = self.state else {
            return;
        };
        // the FIN rule is checked before the response is processed
        if !answer.fin {
            self.end(End::failure(TaskErrorDetail::MultiFragmentResponse));
            return;
        }

        let reaction = Reaction::of(answer.objects);
        // a response whose objects parse is confirmed before anything else, even if it's rejected
        if answer.con && reaction != Reaction::Malformed {
            self.obs.writes.push(Write::Confirm(seq));
        }
        // the IIN of the response is acted on even if the response is rejected
        self.saw_restart(answer.restart);

        // a response can be both rejected and have objects that are wrong
        let mut failures = vec![];
        if answer.iin2 & BAD_REQUEST_ERRORS != 0 {
            failures.push(Failure::Task(TaskErrorDetail::RejectedByIin2(Iin::new(
                Iin1::new(iin1),
                Iin2::new(answer.iin2),
            ))));
        }
        let command = self.task.is_command();
        match reaction {
            Reaction::Correct => {}
            Reaction::Malformed => failures.push(Failure::Task(MALFORMED_OBJECTS)),
            Reaction::ChangedIndex if command => {
                failures.push(Failure::Command(CommandResponseError::ObjectValueMismatch))
            }
            Reaction::Unexpected if command => {
                failures.push(Failure::Command(CommandResponseError::HeaderCountMismatch))
            }
            Reaction::Unexpected | Reaction::ChangedIndex => {
                failures.push(Failure::Task(TaskErrorDetail::UnexpectedResponseHeaders))
            }
        }
        if !failures.is_empty() {
            self.end(End::Failure(failures));
            return;
        }

        if matches!(self.task, Task::User(Kind::SelectBeforeOperate)) && !operating {
            // then the operate, with the next sequence number
            let seq = self.next_seq;
            self.obs.writes.push(Write::Request(
                FunctionCode::Operate,
                seq,
                self.task.request_objects(),
            ));
            self.state = State::Response {
                operating: true,
                seq,
                deadline: self.now.saturating_add(TIMEOUT),
            };
            self.next_seq = next_seq(seq);
            return;
        }
        self.end(End::Success(seq));
    }
}

/// The read handler callbacks for one fragment
fn delivery(read_type: ReadType, measurement: Option<Measurement>) -> Vec<ReadEvent> {
    let mut events = vec![ReadEvent::BeginFragment(read_type)];
    match measurement {
        Some(Measurement::Analog) => events.push(ReadEvent::AnalogInput),
        Some(Measurement::Binary) => events.push(ReadEvent::BinaryInput),
        None => {}
    }
    events.push(ReadEvent::EndFragment(read_type));
    events
}

/// What the requester got, and when
#[derive(Debug, PartialEq)]
enum ReplyObs {
    /// the task has no requester
    None,
    /// no reply yet
    Pending,
    /// the reply, and the time since the task started
    Done(Reply, Duration),
}

/// A case run against the master, with the model's expected outcome for every step
struct Run {
    task: Task,
    expected: Vec<Expected>,
    observed: Vec<StepObs>,
    reply: ReplyObs,
    /// what the master did after a read was requested through the API, once the task ended
    probe: StepObs,
    /// what the requester of that read had before the session ended, and after
    probe_reply: [Option<Reply>; 2],
    /// what the model expects and what the master did in each step of [`next_session`]
    reconnect: Vec<(StepObs, StepObs)>,
    /// the master's deadline when the next session began, as the model expects it and as it was
    next_deadline: [Option<Duration>; 2],
}

impl Run {
    fn check(&self) -> Result<(), TestCaseError> {
        prop_assert_eq!(self.expected.len(), self.observed.len());
        let mut ending = None;
        for (step, (expected, observed)) in self.expected.iter().zip(&self.observed).enumerate() {
            let expected = expected.chosen(observed, self.task);
            prop_assert_eq!(&expected.obs, observed, "step {}", step);
            ending = ending.or(expected.ending);
        }
        let Some(ending) = ending else {
            return Err(TestCaseError::fail("the task never ended"));
        };
        let expected = match self.task {
            Task::User(kind) => ReplyObs::Done(ending.end.reply(kind), millis(ending.time)),
            Task::StartupIntegrity => ReplyObs::None,
        };
        prop_assert_eq!(&self.reply, &expected);
        prop_assert_eq!(&self.probe, &ending.probe);
        let disconnected = Reply::Read(Err(TaskError(TaskErrorDetail::Disconnected)));
        prop_assert_eq!(&self.probe_reply, &[None, Some(disconnected)]);
        for (step, (expected, observed)) in self.reconnect.iter().enumerate() {
            prop_assert_eq!(expected, observed, "reconnect step {}", step);
        }
        prop_assert_eq!(self.next_deadline[0], self.next_deadline[1]);
        Ok(())
    }
}

/// The master running the task, and what the test has seen of it
struct Master<'a> {
    harness: MasterHarness<'a>,
    /// callbacks of the other outstation's association
    other: Log,
    /// the requester's reply, until it arrives
    pending: Option<Pending>,
    reply: ReplyObs,
}

/// A master with an association with the outstation that runs `task`, which starts when the clock
/// starts, for [`Master::start`]
fn owner(task: Task) -> TestMaster {
    let config = match task {
        Task::User(_) => AssociationConfig::quiet(),
        Task::StartupIntegrity => AssociationConfig {
            startup_integrity_classes: Classes::class0(),
            // a failed scan isn't retried while the case runs
            auto_tasks_retry_strategy: RetryStrategy::new(
                Period::from_secs(3600),
                Period::from_secs(3600),
            ),
            ..AssociationConfig::quiet()
        },
    };
    let config = config.keep_alive(Some(Period::from_millis(KEEP_ALIVE)));
    create_association_with_time(config, TestTime::Fixed)
}

impl<'a> Master<'a> {
    /// A session of `owner`, from [`owner`], whose association starts `task` when the clock starts,
    /// with another association with the other outstation
    fn start(owner: &'a mut TestMaster, task: Task) -> Self {
        let mut harness = owner.begin();
        let other = Log::default();
        harness
            .add_association(
                OTHER,
                AssociationConfig::quiet(),
                TestApp::new().log(other.clone()),
            )
            .unwrap();
        let (pending, reply) = match task {
            Task::User(kind) => (Some(kind.request(&mut harness)), ReplyObs::Pending),
            Task::StartupIntegrity => (None, ReplyObs::None),
        };
        let mut master = Self {
            harness,
            other,
            pending,
            reply,
        };
        master.note_reply();
        master
    }

    /// The next session of `owner`, after [`Master::start`]'s ended, whose other association's
    /// callbacks go to `other`
    fn resume(owner: &'a mut TestMaster, other: Log) -> Self {
        Self {
            harness: owner.begin(),
            other,
            pending: None,
            reply: ReplyObs::None,
        }
    }

    /// Hand the master `bytes` from `source`
    fn receive(&mut self, source: EndpointAddress, bytes: &[u8]) {
        self.harness.process_response_from(source, bytes);
        self.note_reply();
    }

    /// Wait `ms` milliseconds, noting the exact time the requester's reply arrives: the master is
    /// polled only at its deadlines, and the reply is looked for after each
    fn wait(&mut self, ms: u64) {
        let target = self.harness.elapsed().saturating_add(millis(ms));
        while !self.harness.step_toward(target) {
            self.note_reply();
        }
    }

    /// If the requester's reply arrived, record it with the time on the clock
    fn note_reply(&mut self) {
        let Some(reply) = self.pending.as_ref().and_then(Pending::take) else {
            return;
        };
        self.reply = ReplyObs::Done(reply, self.harness.elapsed());
        self.pending = None;
    }

    /// What the master did since the last observation
    fn observe(&mut self) -> StepObs {
        let mut obs = StepObs::default();
        while let Some(Transmission { to, sent, .. }) = self.harness.next_transmission() {
            obs.writes.push(Write::classify(to, &sent));
        }
        obs.main = self.harness.read_events.pop();
        obs.info = self.harness.assoc_events.pop();
        obs.other = self.other.pop();
        obs
    }
}

/// Run the task against the steps, stopping once the model says it ended, and silence after them
fn execute(task: Task, steps: &[Step]) -> Run {
    let mut owner = owner(task);
    let mut master = Master::start(&mut owner, task);
    let mut model = Model::new(task);
    let mut expected = vec![];
    let mut observed = vec![];

    model.advance(TICK);
    master.wait(TICK);
    expected.push(model.take_step());
    observed.push(master.observe());

    let silence = Step {
        input: Input::Silence,
        wait: FINAL_WAIT,
    };
    for step in steps.iter().chain([&silence]) {
        if model.done() {
            break;
        }
        if let Some((source, bytes)) = model.input(step.input) {
            master.receive(source, &bytes);
        }
        let mut ms = model.wait(step.wait);
        // a wait through the deadline is also observed just before it, so a task that times out
        // early is seen, whether or not it has a requester whose reply is timed
        if let Some(before) = model.before_deadline(ms) {
            model.advance(before);
            master.wait(before);
            expected.push(model.take_step());
            observed.push(master.observe());
            ms = ms.saturating_sub(before);
        }
        model.advance(ms);
        master.wait(ms);
        expected.push(model.take_step());
        observed.push(master.observe());
    }

    // a read requested now is the next request, unless clearing the restart is
    let probe_read = Kind::Read.request(&mut master.harness);
    master.wait(TICK);
    model.now = model.now.saturating_add(TICK);
    let probe = master.observe();
    let reply = core::mem::replace(&mut master.reply, ReplyObs::None);

    // the session ends with that read unanswered, or queued behind clearing the restart, and
    // another begins
    let before = probe_read.take();
    master.harness.end_session(EndReason::Disconnected);
    let mut reconnect = vec![(model.end_session(), master.observe())];
    let probe_reply = [before, probe_read.take()];
    let other = master.other.clone();
    drop(master);
    let (next_deadline, next) = next_session(&mut model, Master::resume(&mut owner, other));
    reconnect.extend(next);

    Run {
        task,
        expected,
        observed,
        reply,
        probe,
        probe_reply,
        reconnect,
        next_deadline,
    }
}

/// An unsolicited response with data from the outstation, which the session after the task's
/// sends
const WITH_DATA: Unsolicited = Unsolicited {
    source: Source::Outstation,
    seq: 0,
    con: true,
    restart: false,
    objects: Objects::AnalogStatic,
    repeat: false,
};

/// The session after the task's, which must start the startup integrity scan again and accept no
/// unsolicited data from the outstation until it completes, forget the unsolicited fragments it
/// accepted, and keep the keep-alive deadline.
///
/// Once it begins, the master's deadline is the keep-alive's, or the scan's response timeout. The
/// outstation and the other outstation each send the last unsolicited fragment the master
/// accepted from them, except one that reports a restart, which would start other tasks; the
/// outstation sends [`WITH_DATA`], answers the scan, if it started again, and sends [`WITH_DATA`]
/// again, which the master accepts once the scan completes. Then it sends each malformed fragment,
/// and the master waits until the keep-alive is due. The scan is answered because the keep-alive
/// waits for the automatic tasks to complete.
///
/// Returns the master's deadline once the session began, as the model expects it and as it was,
/// and what the model expects of each step and what the master did.
fn next_session(
    model: &mut Model,
    mut master: Master,
) -> ([Option<Duration>; 2], Vec<(StepObs, StepObs)>) {
    let replay = |accepted: Option<Unsolicited>| {
        accepted
            .filter(|unsolicited| !unsolicited.restart)
            .map_or(Input::Silence, |unsolicited| {
                Input::Unsolicited(Unsolicited {
                    repeat: false,
                    ..unsolicited
                })
            })
    };
    let inputs = [
        replay(model.accepted[0]),
        replay(model.accepted[1]),
        Input::Unsolicited(WITH_DATA),
    ];

    let mut steps = vec![(model.begin_session(), master.observe())];
    let deadline = [
        Some(millis(model.next_deadline())),
        master
            .harness
            .deadline()
            .map(|deadline| deadline.to_elapsed()),
    ];
    let mut step = |model: &mut Model, master: &mut Master, wait: u64| {
        model.now = model.now.saturating_add(wait);
        master.wait(wait);
        steps.push((model.take_step().obs, master.observe()));
    };
    for input in inputs {
        if let Some((source, bytes)) = model.input(input) {
            master.receive(source, &bytes);
        }
        step(model, &mut master, TICK);
    }
    if let Some(bytes) = model.answer_scan() {
        master.receive(OUTSTATION, &bytes);
        step(model, &mut master, TICK);
    }
    if let Some((source, bytes)) = model.input(Input::Unsolicited(WITH_DATA)) {
        master.receive(source, &bytes);
    }
    step(model, &mut master, TICK);

    // a fragment that isn't a response doesn't put the keep-alive off
    for bytes in MALFORMED {
        master.receive(OUTSTATION, bytes);
    }
    let due = model.last_activity.saturating_add(KEEP_ALIVE);
    step(
        model,
        &mut master,
        due.saturating_sub(model.now).saturating_sub(1),
    );
    model.obs.writes.push(Write::Other(OUTSTATION, None));
    step(model, &mut master, 1);
    (deadline, steps)
}

fn source() -> impl Strategy<Value = Source> {
    prop_oneof![
        8 => Just(Source::Outstation),
        1 => Just(Source::Other),
        1 => Just(Source::Unknown),
    ]
}

/// mostly short waits, sometimes a large part of a response timeout, and rarely one just short of
/// it or past it
fn wait_ms() -> impl Strategy<Value = u64> {
    prop_oneof![
        16 => Just(1u64),
        4 => Just(2),
        2 => Just(35),
        2 => Just(71),
        1 => Just(142),
        1 => Just(143),
    ]
    .prop_map(|ticks| ticks.saturating_mul(TICK))
}

/// mostly no IIN2 bits, then each request error, and the event buffer overflow that isn't one
fn iin2() -> impl Strategy<Value = u8> {
    prop_oneof![
        6 => Just(0u8),
        1 => Just(0x01),
        1 => Just(0x02),
        1 => Just(0x04),
        1 => Just(0x08),
    ]
}

fn measurement_objects() -> impl Strategy<Value = Objects> {
    prop_oneof![
        4 => Just(Objects::None),
        3 => Just(Objects::AnalogEvent),
        2 => Just(Objects::AnalogStatic),
        1 => Just(Objects::CtoRelative),
        1 => Just(Objects::RelativeWithoutCto),
        1 => Just(Objects::Malformed),
    ]
}

fn response_objects() -> impl Strategy<Value = Objects> {
    prop_oneof![
        6 => Just(Objects::Correct),
        1 => Just(Objects::Unexpected),
        1 => Just(Objects::ChangedIndex),
        1 => Just(Objects::Malformed),
    ]
}

fn answer(read: bool) -> impl Strategy<Value = Answer> {
    let seq = prop_oneof![
        8 => Just(SeqChoice::Expected),
        1 => Just(SeqChoice::Previous),
        1 => Just(SeqChoice::Next),
    ];
    let fir = prop_oneof![10 => Just(Fir::Proper), 1 => Just(Fir::Flipped)];
    // a read's response mostly continues in another fragment, as a correct one must with CON
    let fin_con = if read {
        prop_oneof![
            6 => Just((false, true)),
            3 => Just((true, false)),
            2 => Just((true, true)),
            1 => Just((false, false)),
        ]
        .boxed()
    } else {
        prop_oneof![
            8 => Just((true, false)),
            4 => Just((true, true)),
            1 => Just((false, true)),
            1 => Just((false, false)),
        ]
        .boxed()
    };
    let objects = if read {
        measurement_objects().boxed()
    } else {
        response_objects().boxed()
    };
    (
        source(),
        seq,
        fir,
        fin_con,
        prop::bool::weighted(0.15),
        iin2(),
        objects,
    )
        .prop_map(
            |(source, seq, fir, (fin, con), restart, iin2, objects)| Answer {
                source,
                seq,
                fir,
                fin,
                con,
                restart,
                iin2,
                objects,
            },
        )
}

fn unsolicited() -> impl Strategy<Value = Unsolicited> {
    let source = prop_oneof![
        3 => Just(Source::Outstation),
        1 => Just(Source::Other),
        1 => Just(Source::Unknown),
    ];
    (
        source,
        0u8..16,
        any::<bool>(),
        prop::bool::weighted(0.15),
        measurement_objects(),
        prop::bool::weighted(0.3),
    )
        .prop_map(|(source, seq, con, restart, objects, repeat)| Unsolicited {
            source,
            seq,
            con,
            restart,
            objects,
            repeat,
        })
}

fn input(read: bool) -> impl Strategy<Value = Input> {
    // a malformed fragment from the outstation ends the task, so it comes from others more often
    let malformed_source = prop_oneof![
        1 => Just(Source::Outstation),
        2 => Just(Source::Other),
        2 => Just(Source::Unknown),
    ];
    prop_oneof![
        10 => answer(read).prop_map(Input::Answer),
        3 => unsolicited().prop_map(Input::Unsolicited),
        1 => (malformed_source, 0..MALFORMED.len()).prop_map(|(source, which)| Input::Malformed(source, which)),
        1 => Just(Input::Silence),
    ]
}

fn steps(read: bool) -> impl Strategy<Value = Vec<Step>> {
    prop::collection::vec(
        (input(read), wait_ms()).prop_map(|(input, wait)| Step { input, wait }),
        1..=10,
    )
}

/// Objects a read or unsolicited fragment carries that the master processes
fn valid_objects() -> impl Strategy<Value = Objects> {
    prop_oneof![
        Just(Objects::None),
        Just(Objects::AnalogEvent),
        Just(Objects::AnalogEventChanged),
        Just(Objects::AnalogStatic),
        Just(Objects::CtoRelative),
    ]
}

/// A fragment from the outstation that the master expects, which it confirms and continues from
/// unless it's the last
fn expected_fragment(fin: bool, con: bool, iin2: u8, objects: Objects) -> Step {
    Step {
        input: Input::Answer(Answer {
            source: Source::Outstation,
            seq: SeqChoice::Expected,
            fir: Fir::Proper,
            fin,
            con,
            restart: false,
            iin2,
            objects,
        }),
        wait: TICK,
    }
}

impl Step {
    /// The step, whose answer, if it is one, has `seq` and `fir` instead
    fn with(mut self, seq: SeqChoice, fir: Fir) -> Self {
        if let Input::Answer(answer) = &mut self.input {
            answer.seq = seq;
            answer.fir = fir;
        }
        self
    }
}

/// A response of 17 to 20 fragments, more than the 16 sequence numbers, so they wrap. The last
/// fragment ends it, or more often a malformed fragment from the outstation after it fails the
/// read, which other steps rarely do in the middle of a response. Before the fragment with
/// sequence number 0 that follows 15, a fragment with 15 again, which the read ignores; and
/// sometimes that fragment with 0 has FIR, which fails the read.
fn long_read() -> impl Strategy<Value = Vec<Step>> {
    let fragment = || {
        (iin2(), valid_objects())
            .prop_map(|(iin2, objects)| expected_fragment(false, true, iin2, objects))
    };
    let last = (any::<bool>(), iin2(), valid_objects())
        .prop_map(|(con, iin2, objects)| expected_fragment(true, con, iin2, objects));
    let malformed = (0..MALFORMED.len()).prop_map(|which| Step {
        input: Input::Malformed(Source::Outstation, which),
        wait: TICK,
    });
    let ending = prop_oneof![
        1 => last.prop_map(|last| vec![last]),
        2 => (fragment(), malformed).prop_map(|(fragment, malformed)| vec![fragment, malformed]),
    ];
    (
        prop::collection::vec(fragment(), 16..=19),
        ending,
        prop::bool::weighted(0.4),
    )
        .prop_map(|(mut fragments, ending, fir)| {
            fragments.extend(ending);
            let (before, after) = (fragments.iter().take(16), fragments.iter().skip(16));
            let repeat = expected_fragment(false, true, 0, Objects::AnalogEvent)
                .with(SeqChoice::Previous, Fir::Proper);
            let wrapped = after.enumerate().map(|(i, step)| match i {
                0 if fir => step.with(SeqChoice::Expected, Fir::Flipped),
                _ => *step,
            });
            before.copied().chain([repeat]).chain(wrapped).collect()
        })
}

/// Unsolicited responses from one source with the same header, whose objects change or repeat
/// exactly, before the steps [`steps`] makes: objects of any kind, or an analog event whose value
/// changes from 7 to 8 and then repeats, so only the value differs. Fragments the outstation sends
/// are random enough otherwise that a header repeats with other objects in only a few runs.
fn same_header_unsolicited() -> impl Strategy<Value = Vec<Step>> {
    let source = prop_oneof![Just(Source::Outstation), Just(Source::Other)];
    let objects = prop_oneof![
        3 => prop::collection::vec(valid_objects(), 2..=4),
        1 => Just(vec![
            Objects::AnalogEvent,
            Objects::AnalogEventChanged,
            Objects::AnalogEventChanged,
        ]),
    ];
    (source, 0u8..16, any::<bool>(), objects, steps(true)).prop_map(
        |(source, seq, con, objects, rest)| {
            let mut steps: Vec<Step> = objects
                .into_iter()
                .map(|objects| Step {
                    input: Input::Unsolicited(Unsolicited {
                        source,
                        seq,
                        con,
                        restart: false,
                        objects,
                        repeat: false,
                    }),
                    wait: TICK,
                })
                .collect();
            steps.extend(rest);
            steps
        },
    )
}

/// Mostly [`steps`], and sometimes a long read or unsolicited responses with the same header,
/// which they rarely make
fn read_steps() -> impl Strategy<Value = Vec<Step>> {
    prop_oneof![
        8 => steps(true),
        1 => long_read(),
        1 => same_header_unsolicited(),
    ]
}

fn non_read_kind() -> impl Strategy<Value = Kind> {
    prop::sample::select(vec![
        Kind::DirectOperate,
        Kind::SelectBeforeOperate,
        Kind::ColdRestart,
        Kind::EmptyResponse,
        Kind::DeadBands,
        Kind::AuthFile,
        Kind::OpenFile,
        Kind::CloseFile,
        Kind::WriteFileBlock,
        Kind::GetFileInfo,
    ])
}

/// A select-before-operate whose SELECT and OPERATE are answered at once, each with the echo of
/// the control or an echo with another index. Other steps answer both in only some runs.
fn select_and_operate() -> impl Strategy<Value = Vec<Step>> {
    let echo = || prop_oneof![Just(Objects::Correct), Just(Objects::ChangedIndex)];
    (echo(), any::<bool>(), echo(), any::<bool>()).prop_map(|(select, con, operate, con2)| {
        vec![
            expected_fragment(true, con, 0, select),
            expected_fragment(true, con2, 0, operate),
        ]
    })
}

proptest! {
    // more cases than the other tasks, since few of them read several fragments
    #![proptest_config(crate::util::test_support::proptest_config(128))]

    #[test]
    fn read_tasks_match_the_model(
        task in prop_oneof![Just(Task::User(Kind::Read)), Just(Task::StartupIntegrity)],
        steps in read_steps(),
    ) {
        execute(task, &steps).check()?;
    }
}

proptest! {
    #![proptest_config(crate::util::test_support::proptest_config(64))]

    #[test]
    fn non_read_tasks_match_the_model(
        (kind, steps) in prop_oneof![
            9 => (non_read_kind(), steps(false)),
            1 => select_and_operate().prop_map(|steps| (Kind::SelectBeforeOperate, steps)),
        ],
    ) {
        execute(Task::User(kind), &steps).check()?;
    }
}

/// A read whose first fragment reports an unknown object but has data, and asks for a confirm,
/// then a last fragment without data
fn read_with_a_rejected_fragment() -> Vec<Step> {
    vec![
        expected_fragment(false, true, 0x02, Objects::AnalogEvent),
        expected_fragment(true, true, 0x00, Objects::None),
    ]
}

/// The application's callback and the reply of a user read that failed with `err`
fn read_failed(err: TaskErrorDetail) -> (AssocInfoEvent, Reply) {
    (
        AssocInfoEvent::TaskFailure(TaskType::UserRead, TaskError(err)),
        Reply::Read(Err(TaskError(err))),
    )
}

#[test]
fn the_model_accepts_the_master_and_rejects_known_wrong_outcomes() {
    let task = Task::User(Kind::Read);
    let mut run = execute(task, &read_with_a_rejected_fragment());
    run.check().unwrap();
    // the read ends with its last fragment, which arrives after two waits of a TICK
    let ended = millis(14);

    // the model's expectation, written out
    let read = ReadType::SinglePoll;
    assert_eq!(
        run.expected[1].obs,
        StepObs {
            writes: vec![Write::Confirm(0)],
            main: vec![
                ReadEvent::BeginFragment(read),
                ReadEvent::AnalogInput,
                ReadEvent::EndFragment(read),
            ],
            ..StepObs::default()
        }
    );
    assert_eq!(
        run.expected[2].obs,
        StepObs {
            writes: vec![Write::Confirm(1)],
            main: vec![ReadEvent::BeginFragment(read), ReadEvent::EndFragment(read)],
            info: vec![AssocInfoEvent::TaskSuccess(
                TaskType::UserRead,
                FunctionCode::Read,
                Sequence::new(1)
            )],
            ..StepObs::default()
        }
    );
    assert_eq!(run.reply, ReplyObs::Done(Reply::Read(Ok(())), ended));
    assert_eq!(
        run.probe,
        StepObs {
            writes: vec![Write::Request(FunctionCode::Read, 1, class_0_objects())],
            info: vec![AssocInfoEvent::TaskStart(
                TaskType::UserRead,
                FunctionCode::Read,
                Sequence::new(1)
            )],
            ..StepObs::default()
        }
    );

    // confirming the last fragment with the first fragment's sequence number
    let observed = run.observed.clone();
    run.observed[2].writes = vec![Write::Confirm(0)];
    run.check().unwrap_err();
    run.observed = observed;

    // continuing the request sequence numbers from the last fragment rather than the request
    let probe = run.probe.clone();
    run.probe.writes = vec![Write::Request(FunctionCode::Read, 2, class_0_objects())];
    run.check().unwrap_err();
    run.probe = probe;

    // failing the read for the request error, though it returned data
    let (event, reply) = read_failed(TaskErrorDetail::RejectedByIin2(Iin::new(
        Iin1::new(0),
        Iin2::new(0x02),
    )));
    run.observed[2].info = vec![event];
    run.reply = ReplyObs::Done(reply, ended);
    run.check().unwrap_err();
}

// catches a model that pins which of two broken rules a read fragment fails for: no rule says,
// so it accepts either, and nothing else
#[test]
fn a_read_fragment_breaking_the_fir_rule_and_the_fin_con_rule_fails_for_either() {
    let task = Task::User(Kind::Read);
    // a proper first fragment, then a later one with FIR but without FIN or CON
    let fragments = [
        expected_fragment(false, true, 0, Objects::AnalogEvent),
        expected_fragment(false, false, 0, Objects::AnalogEvent)
            .with(SeqChoice::Expected, Fir::Flipped),
    ];
    let mut run = execute(task, &fragments);
    run.check().unwrap();

    for (err, accepted) in [
        (TaskErrorDetail::UnexpectedFir, true),
        (TaskErrorDetail::NonFinWithoutCon, true),
        (TaskErrorDetail::ResponseTimeout, false),
    ] {
        let (event, reply) = read_failed(err);
        run.observed[2].info = vec![event];
        run.reply = ReplyObs::Done(reply, millis(2 * TICK));
        assert_eq!(run.check().is_ok(), accepted, "{err:?}");
    }
}

// catches a model that pins whether a rejected response with malformed objects fails as rejected
// or as malformed: no rule says, so it accepts either, and nothing else
#[test]
fn a_rejected_response_with_malformed_objects_fails_for_either() {
    let task = Task::User(Kind::ColdRestart);
    // the response reports an unknown object, and its objects don't parse
    let response = expected_fragment(true, false, 0x02, Objects::Malformed);
    let mut run = execute(task, &[response]);
    run.check().unwrap();

    let rejected = TaskErrorDetail::RejectedByIin2(Iin::new(Iin1::new(0), Iin2::new(0x02)));
    for (err, accepted) in [
        (rejected, true),
        (MALFORMED_OBJECTS, true),
        (TaskErrorDetail::UnexpectedResponseHeaders, false),
    ] {
        run.observed[1].info = vec![AssocInfoEvent::TaskFailure(
            TaskType::Restart,
            TaskError(err),
        )];
        run.reply = ReplyObs::Done(Reply::Restart(Err(TaskError(err))), millis(TICK));
        assert_eq!(run.check().is_ok(), accepted, "{err:?}");
    }
}

// catches a read whose fragment sequence numbers don't wrap from 15 to 0, which would ignore the
// 17th fragment and time out
#[test]
fn a_read_of_17_fragments_wraps_their_sequence_numbers() {
    let task = Task::User(Kind::Read);
    let mut fragments = vec![expected_fragment(false, true, 0, Objects::AnalogEvent); 16];
    fragments.push(expected_fragment(true, true, 0, Objects::AnalogEvent));
    let run = execute(task, &fragments);
    run.check().unwrap();

    // the 16th fragment has sequence number 15, and the 17th 0
    assert_eq!(run.observed[16].writes, vec![Write::Confirm(15)]);
    assert_eq!(run.observed[17].writes, vec![Write::Confirm(0)]);
    assert_eq!(
        run.observed[17].info,
        vec![AssocInfoEvent::TaskSuccess(
            TaskType::UserRead,
            FunctionCode::Read,
            Sequence::new(0)
        )]
    );
    assert_eq!(
        run.reply,
        ReplyObs::Done(Reply::Read(Ok(())), millis(17 * TICK))
    );
    assert_eq!(
        run.probe.writes,
        vec![Write::Request(FunctionCode::Read, 1, class_0_objects())]
    );
}

// catches a read that takes a repeat of its fragment with sequence number 15 for the one with 0 that
// follows, or lets the fragment with 0 have FIR because its sequence number wrapped
#[test]
fn a_read_ignores_a_repeat_of_fragment_15_and_fails_for_fir_on_fragment_0() {
    let task = Task::User(Kind::Read);
    let mut fragments = vec![expected_fragment(false, true, 0, Objects::AnalogEvent); 16];
    let next = expected_fragment(false, true, 0, Objects::AnalogEvent);
    fragments.push(next.with(SeqChoice::Previous, Fir::Proper));
    fragments.push(next.with(SeqChoice::Expected, Fir::Flipped));
    let run = execute(task, &fragments);
    run.check().unwrap();

    assert_eq!(run.observed[17], StepObs::default());
    let (event, reply) = read_failed(TaskErrorDetail::UnexpectedFir);
    assert_eq!(
        run.observed[18],
        StepObs {
            info: vec![event],
            ..StepObs::default()
        }
    );
    assert_eq!(run.reply, ReplyObs::Done(reply, millis(18 * TICK)));
}

// catches a malformed fragment from the outstation that a read ignores once its first fragment has
// arrived, which the property reaches only in some of its long reads
#[test]
fn a_malformed_fragment_from_the_outstation_fails_a_read_in_progress() {
    let task = Task::User(Kind::Read);
    for which in 0..MALFORMED.len() {
        let steps = [
            expected_fragment(false, true, 0, Objects::AnalogEvent),
            Step {
                input: Input::Malformed(Source::Outstation, which),
                wait: TICK,
            },
        ];
        let run = execute(task, &steps);
        run.check().unwrap();
        let (event, reply) = read_failed(TaskErrorDetail::MalformedHeader);
        assert_eq!(
            run.observed[2],
            StepObs {
                info: vec![event],
                ..StepObs::default()
            }
        );
        assert_eq!(run.reply, ReplyObs::Done(reply, millis(2 * TICK)));
    }
}

#[test]
fn a_startup_integrity_scan_times_out_one_response_timeout_after_its_last_fragment() {
    let first = Step {
        wait: FINAL_WAIT,
        ..expected_fragment(false, true, 0, Objects::AnalogStatic)
    };
    let run = execute(Task::StartupIntegrity, &[first]);
    run.check().unwrap();

    let failed = AssocInfoEvent::TaskFailure(
        TaskType::StartupIntegrity,
        TaskError(TaskErrorDetail::ResponseTimeout),
    );
    // the fragment at 7 ms and nothing else until a millisecond before its timeout at 1007 ms,
    // then the failure
    assert_eq!(run.observed.len(), 3);
    assert_eq!(run.observed[1].writes, vec![Write::Confirm(0)]);
    assert_eq!(run.observed[1].info, vec![]);
    assert_eq!(
        run.observed[2],
        StepObs {
            info: vec![failed],
            ..StepObs::default()
        }
    );
    assert_eq!(run.reply, ReplyObs::None);

    // timing out before 1007 ms, from the request at 0 ms
    let mut early = run;
    early.observed[1].info = vec![failed];
    early.observed[2].info = vec![];
    early.check().unwrap_err();
}

#[test]
fn the_model_rejects_a_missing_confirm_of_a_control_response() {
    let task = Task::User(Kind::DirectOperate);
    let response = expected_fragment(true, true, 0, Objects::Correct);
    let mut run = execute(task, &[response]);
    run.check().unwrap();
    assert_eq!(run.observed[1].writes, vec![Write::Confirm(0)]);
    assert_eq!(
        run.reply,
        ReplyObs::Done(Reply::Command(Ok(())), millis(TICK))
    );

    run.observed[1].writes.clear();
    run.check().unwrap_err();
}
