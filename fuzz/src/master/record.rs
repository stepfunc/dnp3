// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What the harness knows of a case's run: what it sent, what the master sent, and what the
//! callbacks, sinks and readers were told, shared with them so each callback is checked when
//! it's made

use dnp3_core::master::{ReadType, TaskType};

use super::case::MasterCase;
use super::ledger::{Header, Ledger, Observed};
use super::observer::Observer;

/// The record of a case's run
pub(crate) struct Record {
    pub(crate) ledger: Ledger,
    pub(crate) observer: Observer,
    pub(crate) requests: Requests,
    pub(crate) readers: Readers,
    /// the task that started and hasn't ended
    running: Option<Running>,
    /// whether the read handlers abort reads on the fragments of this run
    pub(crate) abort: bool,
}

/// A task in progress
#[derive(Copy, Clone, Debug)]
struct Running {
    station: usize,
    task_type: TaskType,
    /// whether a handler was told of a fragment of the read and aborted it
    aborted: bool,
}

/// Whether a task of `task_type` reads measurements
pub(crate) fn is_read(task_type: TaskType) -> bool {
    matches!(
        task_type,
        TaskType::UserRead
            | TaskType::PeriodicPoll
            | TaskType::StartupIntegrity
            | TaskType::AutoEventScan
    )
}

impl Record {
    /// The record of a run of a master configured by `config`
    pub(crate) fn new(config: &MasterCase) -> Self {
        Self {
            ledger: Ledger::default(),
            observer: Observer::new(config),
            requests: Requests::default(),
            readers: Readers::default(),
            running: None,
            abort: false,
        }
    }

    /// ORACLE: a task starts only when no other is in progress
    pub(crate) fn task_started(
        &mut self,
        station: usize,
        task_type: TaskType,
        function: u8,
        seq: u8,
    ) {
        assert!(
            self.running.is_none(),
            "{task_type:?} started at outstation {station} while {:?} runs",
            self.running
        );
        self.running = Some(Running {
            station,
            task_type,
            aborted: false,
        });
        self.observer.task_started(station, seq, function);
    }

    /// ORACLE: a task ends once, after it started, as the same type
    pub(crate) fn task_ended(&mut self, station: usize, task_type: TaskType) {
        let running = self.running.take();
        assert!(
            matches!(running, Some(x) if x.station == station && x.task_type == task_type),
            "{task_type:?} ended at outstation {station} while {running:?} runs"
        );
        self.observer.task_cleared(station);
    }

    /// The task of `task_type` at `station` succeeded with `function` and `seq`. ORACLE: not a
    /// read a handler aborted
    pub(crate) fn task_succeeded(
        &mut self,
        station: usize,
        task_type: TaskType,
        function: u8,
        seq: u8,
    ) {
        assert!(
            !self.running.is_some_and(|x| x.aborted),
            "{task_type:?} succeeded at outstation {station}, though a handler aborted it"
        );
        self.task_ended(station, task_type);
        self.observer
            .task_succeeded(station, is_read(task_type), function, seq);
    }

    /// The station a read task runs at, if one does
    pub(crate) fn reading(&self) -> Option<usize> {
        self.running
            .filter(|x| is_read(x.task_type))
            .map(|x| x.station)
    }

    /// ORACLE: a handler of `station` is told of a solicited fragment of `read_type` only while
    /// a read of that type runs there, which no handler aborted: a startup integrity poll, a
    /// periodic poll or an event scan, or a user's read
    pub(crate) fn check_read_type(&self, station: usize, read_type: ReadType) {
        let running = self.running.filter(|x| x.station == station);
        let task_type = running.map(|x| x.task_type);
        let reads = match read_type {
            ReadType::Unsolicited => return,
            ReadType::StartupIntegrity => task_type == Some(TaskType::StartupIntegrity),
            ReadType::PeriodicPoll => matches!(
                task_type,
                Some(TaskType::PeriodicPoll | TaskType::AutoEventScan)
            ),
            ReadType::SinglePoll => task_type == Some(TaskType::UserRead),
        };
        assert!(
            reads,
            "a fragment of {read_type:?} at outstation {station} while {running:?} runs"
        );
        assert!(
            !running.is_some_and(|x| x.aborted),
            "a fragment of {read_type:?} at outstation {station}, after a handler aborted the read"
        );
    }

    /// The master has a new association with `station`
    pub(crate) fn added(&mut self, station: usize) {
        self.observer.new_association(station);
        self.ledger.new_association(station);
    }

    /// The association of `station` was removed: its task in progress may end without telling
    /// its application
    pub(crate) fn removed(&mut self, station: usize) {
        self.observer.removed(station);
        if self.running.is_some_and(|x| x.station == station) {
            self.running = None;
            self.observer.task_cleared(station);
        }
        self.requests.check_done(|x| x == station);
        self.readers.check_done(|x| x == station);
    }

    /// ORACLE: once a session ends, every task that started ended, every accepted request is
    /// complete, and every file reader was told how its read ended
    pub(crate) fn check_session_end(&self) {
        assert!(
            self.running.is_none(),
            "{:?} didn't end with the session",
            self.running
        );
        self.requests.check_done(|_| true);
        self.readers.check_done(|_| true);
    }

    /// The master waited, having handled what it read. `checked` says whether to check what it
    /// owes, which it doesn't when the session ended or read bytes the harness didn't build
    pub(crate) fn end_run(&mut self, checked: bool) {
        if checked {
            self.observer.check_wait();
        }
        self.observer.end_run();
        self.ledger.end_run();
        self.abort = false;
    }

    /// A handler of `station` was told of the fragment with `header` and `values`, of
    /// `read_type`, and aborts a read with it if the run aborts reads. The ledger checks it, and
    /// the master owes it a confirm if it asked for one, while the session has read only whole
    /// frames the harness built
    pub(crate) fn see(
        &mut self,
        station: usize,
        read_type: ReadType,
        header: Header,
        values: &[Observed],
    ) {
        if read_type != ReadType::Unsolicited && self.abort {
            if let Some(running) = &mut self.running {
                running.aborted = true;
            }
        }
        if self.observer.whole_frames {
            self.ledger.see(station, header, values);
            self.observer.delivered(station, header.control);
        }
    }

    /// The application of `station` was told of a duplicate unsolicited response, which the
    /// master owes a confirm if it asked for one
    pub(crate) fn see_duplicate(&mut self, station: usize) {
        if self.observer.whole_frames {
            let control = self.ledger.see_duplicate(station);
            self.observer.delivered(station, control);
        }
    }

    /// A file reader of `station` got the block `number` with `data`
    pub(crate) fn see_block(&mut self, station: usize, number: u32, data: &[u8]) {
        if self.observer.whole_frames {
            self.ledger.see_block(station, number, data);
        }
    }

    /// A file reader of `station` was told the file has `size` bytes
    pub(crate) fn see_size(&self, station: usize, size: u32) {
        if self.observer.whole_frames {
            self.ledger.see_size(station, size);
        }
    }
}

/// The user requests of the case, by the id of their sinks: the outstation each went to, and
/// whether it succeeded once it's complete
#[derive(Default)]
pub(crate) struct Requests {
    requests: Vec<(usize, Option<bool>)>,
}

impl Requests {
    pub(crate) fn add(&mut self, station: usize) -> usize {
        self.requests.push((station, None));
        self.requests.len() - 1
    }

    pub(crate) fn completed(&mut self, id: usize, succeeded: bool) {
        self.requests[id].1 = Some(succeeded);
    }

    /// The requests not complete
    pub(crate) fn pending(&self) -> usize {
        self.requests.iter().filter(|x| x.1.is_none()).count()
    }

    /// ORACLE: the last request, which the API refused, failed when it was refused
    pub(crate) fn check_refused(&self) {
        let last = self.requests.last().map(|x| x.1);
        assert_eq!(last, Some(Some(false)), "a refused request");
    }

    fn check_done<F: Fn(usize) -> bool>(&self, of: F) {
        if let Some(id) = self.requests.iter().position(|x| of(x.0) && x.1.is_none()) {
            panic!(
                "request {id} to outstation {} isn't complete",
                self.requests[id].0
            );
        }
    }
}

/// What a file reader was told
#[derive(Copy, Clone, Debug, Default)]
struct ReaderState {
    station: usize,
    opened: bool,
    /// whether it was told the read completed, rather than aborted, once it was told either
    ended: Option<bool>,
}

/// The file readers of the case, by id
#[derive(Default)]
pub(crate) struct Readers {
    readers: Vec<ReaderState>,
}

impl Readers {
    pub(crate) fn add(&mut self, station: usize) -> usize {
        self.readers.push(ReaderState {
            station,
            ..ReaderState::default()
        });
        self.readers.len() - 1
    }

    /// ORACLE: a reader is told the file is open once, before any block, and before the read
    /// ends
    pub(crate) fn opened(&mut self, id: usize) {
        let reader = &mut self.readers[id];
        assert!(
            reader.ended.is_none(),
            "reader {id} opened after the read ended"
        );
        assert!(!reader.opened, "reader {id} opened twice");
        reader.opened = true;
    }

    /// ORACLE: a reader gets blocks only once the file is open, and before the read ends
    pub(crate) fn block(&mut self, id: usize) {
        let reader = &self.readers[id];
        assert!(
            reader.ended.is_none(),
            "reader {id} got a block after the read ended"
        );
        assert!(
            reader.opened,
            "reader {id} got a block before the file opened"
        );
    }

    /// ORACLE: a reader is told once how its read ended, and that it completed only once the
    /// file is open
    pub(crate) fn ended(&mut self, id: usize, completed: bool) {
        let reader = &mut self.readers[id];
        assert!(
            reader.ended.is_none(),
            "reader {id} told again how the read ended"
        );
        assert!(
            !completed || reader.opened,
            "reader {id} completed a file it never opened"
        );
        reader.ended = Some(completed);
    }

    /// ORACLE: a reader is told how its read ended before it's dropped
    pub(crate) fn dropped(&self, id: usize) {
        assert!(
            self.readers[id].ended.is_some(),
            "reader {id} was dropped without being told how the read ended"
        );
    }

    /// ORACLE: the last reader, whose read the API refused, was told it aborted when it was
    /// refused
    pub(crate) fn check_refused(&self) {
        let last = self.readers.last().map(|x| x.ended);
        assert_eq!(last, Some(Some(false)), "a refused file read");
    }

    fn check_done<F: Fn(usize) -> bool>(&self, of: F) {
        if let Some(id) = self
            .readers
            .iter()
            .position(|x| of(x.station) && x.ended.is_none())
        {
            panic!(
                "reader {id} of outstation {} wasn't told how the read ended",
                self.readers[id].station
            );
        }
    }
}
