// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Generated histories of a read whose handler may abort it from `end_fragment`, checked fragment
//! by fragment against a model written from the read handler's contract: a fragment the handler
//! aborts the read on is confirmed if it asks to be, and the read fails with `ReadAborted` only
//! once that confirm is written, whatever the fragments delivered and whatever IIN2 request errors
//! they reported. Nothing the outstation sends of the response after that reaches a handler, is
//! confirmed or has its IIN processed, and the next request takes the sequence after the read's
//! request, however many fragments the response had (IEEE 1815-2012 4.3 rule 14). A read the
//! handler doesn't abort ends with its last fragment: it succeeds, with that fragment's sequence,
//! unless some fragment reported an IIN2 request error and none delivered a value, and then fails
//! with those errors. A periodic poll, aborted or not, runs next one period after it ended. The
//! expected result is computed from the whole history, with the errors built directly.
//!
//! `read_abort_histories_match_the_model` generates a user read through the association's handler,
//! one with a handler of its own (`read_with`), whose association handler always decides the
//! opposite, and a periodic poll. The read's request has a generated sequence, reached by answering
//! as many reads before it, and its response 1 to 20 fragments, each empty or with an analog event
//! or a static analog value, and sometimes IIN2 bits. In a quarter of the cases every fragment is
//! empty, so request errors decide how a read that isn't aborted ends. Every fragment but the last
//! asks for a confirm, and the last sometimes does. The handler aborts on no fragment, on any of
//! them, on the first, on the last, or on the one whose sequence is 15 or 0, so an abort lands just
//! before or just after the sequence wraps. After an abort the outstation sends any number of the
//! response's remaining fragments anyway, each with the restart IIN bit, which the master would
//! answer with a request if it processed the bit. Half the time the first of them arrives only once
//! the next read awaits its response, which after an abort on the first fragment is a fragment
//! without FIR with the sequence the next read awaits. Unsolicited responses with data arrive
//! between fragments, and the association's handler sometimes aborts those, which changes nothing:
//! one it aborted is sent again and taken as a duplicate. Each handler records the control field of
//! the header each `end_fragment` receives, which is checked against the fragment's. Each fragment
//! of the read is handled without running the core, then a confirm it asks for is offered, and
//! checked to have ended nothing yet, before it's written. Each case ends with a read requested at
//! once, whose request and answer show where the association's sequence went.
//!
//! Some inputs are robustness inputs rather than what a conforming outstation sends (IEEE
//! 1815-2012 4.3 rules 23 and 24): a final fragment with events that doesn't ask for a confirm, and
//! several continuations of an aborted response sent without the confirms they asked for.
//!
//! Measured over 20 seeds, every run of 64 cases reaches an abort on the fragment with 15 followed
//! by the one with 0, on the one with 0 after a wrap, on a last fragment without a confirm, and
//! after request errors without values, and a continuation with the next read's sequence that
//! arrives once that read awaits its response. A read that isn't aborted and fails for its request
//! errors is rarer, one or two a run, and some runs have none; `outcomes.rs` and the task model pin
//! it. A static value with a request error in a later fragment is rarer still, so a fixed history
//! below pins it.
//!
//! Not generated: malformed or rejected fragments, timeouts and session ends, which the task model
//! (`task_model.rs`) generates without an abort, and the startup integrity scan and event scans.
//! The examples in `read_abort.rs` pin a continuation that arrives during a link status check,
//! and how an aborted read whose confirm is left unsent settles is in `outcomes.rs`.

use core::time::Duration;

use proptest::prelude::*;
use proptest::sample::Index;

use crate::app::{ControlField, FunctionCode, Iin, Iin1, Iin2, Sequence};
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorDetail;
use crate::master::session::core_harness::{create_association, MasterHarness};
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::{
    analog_event, analog_static, class_0, class_0_request, empty_response, read_fragment, response,
    solicited_confirm, unsol_confirm, unsol_with_data,
};
use crate::master::tests::harness::{
    fragment_with_data, AssocInfoEvent, ReadEvent, ReadEventHandler, ReadEventQueue,
};
use crate::master::{ReadAction, ReadType, TaskError, TaskType};
use crate::util::clock::MonotonicTime;
use crate::util::test_support::proptest_config;

/// The period of the poll under test, longer than any case runs once the poll has started
const POLL_PERIOD: Duration = Duration::from_secs(60);

/// The most fragments a generated response has
const MAX_FRAGMENTS: usize = 20;

/// The restart IIN bit, which a continuation of an aborted response carries
const RESTART: u8 = 0x80;

/// Who reads the response, and so whose handler decides whether the read goes on
#[derive(Copy, Clone, Debug)]
enum Reader {
    /// a user read through the association's handler
    Association,
    /// a user read with a handler of its own
    Own,
    /// a periodic poll, through the association's handler
    Poll,
}

/// The objects of a fragment of the read
#[derive(Copy, Clone, Debug)]
enum Objects {
    None,
    /// one analog input event (g32v2)
    Event,
    /// one static analog input (g30v2)
    Static,
}

impl Objects {
    fn bytes(self) -> Vec<u8> {
        match self {
            Objects::None => vec![],
            Objects::Event => analog_event(0x01, 7).to_vec(),
            Objects::Static => analog_static(0x01, 7).to_vec(),
        }
    }

    fn has_value(self) -> bool {
        match self {
            Objects::None => false,
            Objects::Event | Objects::Static => true,
        }
    }

    /// The callbacks of a `read_type` fragment with these objects
    fn events(self, read_type: ReadType) -> Vec<ReadEvent> {
        match self {
            Objects::None => vec![
                ReadEvent::BeginFragment(read_type),
                ReadEvent::EndFragment(read_type),
            ],
            Objects::Event | Objects::Static => fragment_with_data(read_type).to_vec(),
        }
    }
}

#[derive(Copy, Clone, Debug)]
struct Fragment {
    iin2: u8,
    objects: Objects,
    /// whether the fragment asks for a confirm if it's the last; every other one does
    con_if_last: bool,
    /// an unsolicited response that arrives before the fragment, and what the association's
    /// handler ends it with
    unsolicited: Option<ReadAction>,
}

/// Which fragment the handler aborts the read on
#[derive(Copy, Clone, Debug)]
enum AbortAt {
    Never,
    Any,
    /// the first: its next fragment has the sequence of the next request
    First,
    Last,
    /// the one with sequence 15: the next has 0
    BeforeWrap,
    /// the one with sequence 0, after one with 15 unless it's the first
    AfterWrap,
}

#[derive(Clone, Debug)]
struct History {
    reader: Reader,
    /// the sequence of the read's request, and of its response's first fragment
    first: u8,
    fragments: Vec<Fragment>,
    /// the fragment the handler aborts the read on, if it does
    abort: Option<usize>,
    /// how many of the fragments after the aborted one the outstation sends anyway
    trailing: usize,
    /// whether the first of those arrives only once the next read awaits its response
    defer: bool,
}

impl History {
    /// The history of `fragments`, aborted where `abort_at` and `position` say, whose read's
    /// request has sequence `first` unless the abort's place sets it; `trailing` picks how many
    /// fragments follow an abort
    fn new(
        reader: Reader,
        fragments: Vec<Fragment>,
        abort_at: AbortAt,
        position: Index,
        first: u8,
        trailing: Index,
    ) -> Self {
        let last = fragments.len().saturating_sub(1);
        let chosen = position.index(fragments.len());
        let at = u8::try_from(chosen).unwrap();
        let (abort, first) = match abort_at {
            AbortAt::Never => (None, first),
            AbortAt::Any => (Some(chosen), first),
            AbortAt::First => (Some(0), first),
            AbortAt::Last => (Some(last), first),
            AbortAt::BeforeWrap => (Some(chosen), 15_u8.wrapping_sub(at) & 0x0F),
            AbortAt::AfterWrap => (Some(chosen), 0_u8.wrapping_sub(at) & 0x0F),
        };
        let trailing = abort.map_or(0, |abort| {
            trailing.index(last.saturating_sub(abort).saturating_add(1))
        });
        Self {
            reader,
            first,
            fragments,
            abort,
            trailing,
            defer: false,
        }
    }

    fn last(&self) -> usize {
        self.fragments.len().saturating_sub(1)
    }

    /// The fragment the read ends with
    fn end(&self) -> usize {
        self.abort.unwrap_or(self.last())
    }

    /// How many fragments the outstation sends
    fn sent(&self) -> usize {
        self.abort.map_or(self.fragments.len(), |abort| {
            abort.saturating_add(self.trailing).saturating_add(1)
        })
    }

    /// The continuation of an aborted response that arrives once the next read awaits its
    /// response, if one does: the first after the aborted fragment
    fn deferred(&self) -> Option<usize> {
        let abort = self.abort?;
        (self.defer && self.trailing > 0).then_some(abort.saturating_add(1))
    }

    /// The control field of fragment `index`
    fn control(&self, index: usize) -> ControlField {
        let offset = u8::try_from(index).unwrap();
        let seq = Sequence::new(self.first.wrapping_add(offset) & 0x0F);
        let fin = index == self.last();
        let con = !fin || self.fragments[index].con_if_last;
        ControlField::response(seq, index == 0, fin, con)
    }

    /// Fragment `index` as the outstation sends it: with the restart bit if it follows the
    /// fragment the read was aborted on
    fn bytes(&self, index: usize) -> Vec<u8> {
        let fragment = self.fragments[index];
        let iin1 = if self.abort.is_some_and(|abort| index > abort) {
            RESTART
        } else {
            0
        };
        let iin = Iin::new(Iin1::new(iin1), Iin2::new(fragment.iin2));
        response(self.control(index), iin, &fragment.objects.bytes())
    }

    /// How the read ends: aborted, or decided by the request errors and values of every fragment
    fn result(&self) -> Result<(), TaskErrorDetail> {
        if self.abort.is_some() {
            return Err(TaskErrorDetail::ReadAborted);
        }
        let errors = self
            .fragments
            .iter()
            .fold(0, |errors, fragment| errors | (fragment.iin2 & 0x07));
        let values = self.fragments.iter().any(|f| f.objects.has_value());
        if errors == 0 || values {
            return Ok(());
        }
        let iin = Iin::new(Iin1::default(), Iin2::new(errors));
        Err(TaskErrorDetail::RejectedByIin2(iin))
    }
}

fn fragment() -> impl Strategy<Value = Fragment> {
    (
        prop_oneof![3 => Just(0_u8), 1 => 0_u8..16],
        prop_oneof![
            Just(Objects::None),
            Just(Objects::Event),
            Just(Objects::Static)
        ],
        any::<bool>(),
        prop_oneof![
            6 => Just(None),
            1 => Just(Some(ReadAction::Continue)),
            1 => Just(Some(ReadAction::Abort)),
        ],
    )
        .prop_map(|(iin2, objects, con_if_last, unsolicited)| Fragment {
            iin2,
            objects,
            con_if_last,
            unsolicited,
        })
}

fn history() -> impl Strategy<Value = History> {
    (
        prop_oneof![
            Just(Reader::Association),
            Just(Reader::Own),
            Just(Reader::Poll)
        ],
        prop::collection::vec(fragment(), 1..=MAX_FRAGMENTS),
        // a response without values, so request errors decide how a read that isn't aborted ends
        prop::bool::weighted(0.25),
        prop_oneof![
            1 => Just(AbortAt::Never),
            3 => Just(AbortAt::Any),
            1 => Just(AbortAt::First),
            1 => Just(AbortAt::Last),
            1 => Just(AbortAt::BeforeWrap),
            1 => Just(AbortAt::AfterWrap),
        ],
        any::<Index>(),
        0_u8..16,
        any::<Index>(),
        any::<bool>(),
    )
        .prop_map(
            |(reader, mut fragments, empty, abort_at, position, first, trailing, defer)| {
                if empty {
                    for fragment in &mut fragments {
                        fragment.objects = Objects::None;
                    }
                }
                let history = History::new(reader, fragments, abort_at, position, first, trailing);
                History { defer, ..history }
            },
        )
}

/// A read, and who is told how it ends besides the application
enum Requester {
    Read(Slot<Result<(), TaskError>>),
    /// a read with its own handler, and what that handler received
    Own(
        Slot<Result<Box<ReadEventHandler>, TaskError>>,
        ReadEventQueue,
    ),
    /// a poll tells only the application
    Poll,
}

impl Requester {
    fn read_type(&self) -> ReadType {
        match self {
            Requester::Read(_) | Requester::Own(..) => ReadType::SinglePoll,
            Requester::Poll => ReadType::PeriodicPoll,
        }
    }

    fn task_type(&self) -> TaskType {
        match self {
            Requester::Read(_) | Requester::Own(..) => TaskType::UserRead,
            Requester::Poll => TaskType::PeriodicPoll,
        }
    }

    /// What the requester was told since it was last asked
    fn take(&self) -> Option<Result<(), TaskError>> {
        match self {
            Requester::Read(slot) => slot.take(),
            Requester::Own(slot, _) => slot.take().map(|result| result.map(|_| ())),
            Requester::Poll => None,
        }
    }
}

/// A read in progress, and the handlers and callbacks it's observed through
struct Run<'h, 'a> {
    harness: &'h mut MasterHarness<'a>,
    requester: Requester,
}

impl<'h, 'a> Run<'h, 'a> {
    /// Start a read by `reader`, expecting its request with `seq`
    fn start(harness: &'h mut MasterHarness<'a>, reader: Reader, seq: Sequence) -> Self {
        let requester = match reader {
            Reader::Association => Requester::Read(harness.read(class_0())),
            Reader::Own => {
                let handler = ReadEventHandler::new();
                let own = handler.events();
                Requester::Own(harness.read_with(class_0(), handler), own)
            }
            Reader::Poll => {
                harness.add_poll(class_0(), POLL_PERIOD);
                harness.advance(POLL_PERIOD);
                Requester::Poll
            }
        };
        harness.expect_write(&class_0_request(seq));
        harness.expect_nothing_sent();
        assert_eq!(
            harness.assoc_events.pop(),
            [AssocInfoEvent::TaskStart(
                requester.task_type(),
                FunctionCode::Read,
                seq
            )]
        );
        Self { harness, requester }
    }

    /// End each fragment of the read with `action`; the association's handler, if it isn't the
    /// read's, ends each with the other action
    fn set_read_action(&mut self, action: ReadAction) {
        match &self.requester {
            Requester::Own(_, own) => {
                own.set_action(action);
                let other = match action {
                    ReadAction::Continue => ReadAction::Abort,
                    ReadAction::Abort => ReadAction::Continue,
                };
                self.harness.read_events.set_action(other);
            }
            Requester::Read(_) | Requester::Poll => self.harness.read_events.set_action(action),
        }
    }

    /// Expect the read's handler to have received `events`, ending fragments with headers with
    /// `ends`, and the association's, if it's another, nothing
    fn expect_read(&mut self, events: &[ReadEvent], ends: &[ControlField]) {
        let association = &mut self.harness.read_events;
        let (read, other) = match &mut self.requester {
            Requester::Own(_, own) => (own, Some(association)),
            Requester::Read(_) | Requester::Poll => (association, None),
        };
        assert_eq!(read.pop(), events);
        assert_eq!(read.pop_ends(), ends);
        if let Some(other) = other {
            assert_eq!(other.pop(), []);
            assert_eq!(other.pop_ends(), []);
        }
    }

    /// Expect the association's handler to have received `events`, ending fragments with headers
    /// with `ends`, and the read's own handler, if it has one, nothing
    fn expect_association(&mut self, events: &[ReadEvent], ends: &[ControlField]) {
        assert_eq!(self.harness.read_events.pop(), events);
        assert_eq!(self.harness.read_events.pop_ends(), ends);
        if let Requester::Own(_, own) = &mut self.requester {
            assert_eq!(own.pop(), []);
            assert_eq!(own.pop_ends(), []);
        }
    }

    /// Expect the read to have ended with `ending`, if it's given, or not to have ended
    fn expect_ending(&mut self, ending: Option<Result<(), TaskErrorDetail>>, seq: Sequence) {
        let task = self.requester.task_type();
        let (info, reply) = match ending {
            None => (vec![], None),
            Some(Ok(())) => (
                vec![AssocInfoEvent::TaskSuccess(task, FunctionCode::Read, seq)],
                Some(Ok(())),
            ),
            Some(Err(err)) => (
                vec![AssocInfoEvent::TaskFailure(task, TaskError(err))],
                Some(Err(TaskError(err))),
            ),
        };
        assert_eq!(self.harness.assoc_events.pop(), info);
        let reply = match self.requester {
            Requester::Poll => None,
            Requester::Read(_) | Requester::Own(..) => reply,
        };
        assert_eq!(self.requester.take(), reply);
    }

    /// Expect the master's deadline once the read has ended: a poll's next run, a period from now,
    /// and otherwise none, since the association is quiet
    fn expect_deadline(&self) {
        let expected = match self.requester {
            Requester::Poll => {
                let next = self.harness.elapsed().checked_add(POLL_PERIOD).unwrap();
                Some(MonotonicTime::from_elapsed(next))
            }
            Requester::Read(_) | Requester::Own(..) => None,
        };
        assert_eq!(self.harness.deadline(), expected);
    }

    /// Write the confirm the core offers, checking that nothing has ended before it's written
    fn write_confirm(&mut self) {
        let info = self.harness.assoc_events.clone();
        let requester = &self.requester;
        self.harness.write_offered_after(|| {
            assert_eq!(info.len(), 0);
            assert_eq!(requester.take(), None);
        });
    }

    /// Fragment `index` of `history`, which the read hasn't ended before
    fn fragment(&mut self, history: &History, index: usize) {
        let fragment = history.fragments[index];
        let control = history.control(index);
        let action = if history.abort == Some(index) {
            ReadAction::Abort
        } else {
            ReadAction::Continue
        };
        self.set_read_action(action);
        let ending = (index == history.end()).then(|| history.result());

        // the handler receives the fragment as it's handled
        self.harness
            .process_response_without_running(&history.bytes(index));
        let events = fragment.objects.events(self.requester.read_type());
        self.expect_read(&events, &[control]);
        if control.con {
            // a read that ends with a fragment that asks for a confirm ends once it's written
            self.expect_ending(None, control.seq);
            self.write_confirm();
            self.harness.expect_write(&solicited_confirm(control.seq));
        } else {
            self.expect_ending(ending, control.seq);
            self.harness.run();
        }
        self.harness.expect_nothing_sent();
        if control.con {
            self.expect_ending(ending, control.seq);
        }
        if ending.is_some() {
            self.expect_deadline();
        }
    }

    /// A fragment that no read awaits, which nothing receives and nothing answers
    fn discarded(&mut self, bytes: &[u8]) {
        self.set_read_action(ReadAction::Continue);
        self.harness.process_response(bytes);
        self.harness.expect_nothing_sent();
        self.expect_read(&[], &[]);
        assert_eq!(self.harness.assoc_events.pop(), []);
        assert_eq!(self.requester.take(), None);
    }

    /// The unsolicited response with `seq` and `value`, which the association's handler ends with
    /// `action`: it's confirmed and reported, and the read goes on as it was. Once the handler
    /// aborted it, it's sent again, as the outstation would if the confirm were lost, and taken
    /// for a duplicate
    fn unsolicited(&mut self, seq: Sequence, value: i16, action: ReadAction) {
        let bytes = unsol_with_data(seq, value, false);
        self.harness.read_events.set_action(action);
        self.harness.process_response(&bytes);
        self.harness.expect_write(&unsol_confirm(seq));
        self.harness.expect_nothing_sent();
        let control = ControlField::unsolicited_response(seq);
        self.expect_association(&fragment_with_data(ReadType::Unsolicited), &[control]);
        assert_eq!(
            self.harness.assoc_events.pop(),
            [AssocInfoEvent::Unsolicited(false, seq)]
        );
        assert_eq!(self.requester.take(), None);

        if action == ReadAction::Abort {
            self.harness.process_response(&bytes);
            self.harness.expect_write(&unsol_confirm(seq));
            self.harness.expect_nothing_sent();
            self.expect_association(&[], &[]);
            assert_eq!(
                self.harness.assoc_events.pop(),
                [AssocInfoEvent::Unsolicited(true, seq)]
            );
            assert_eq!(self.requester.take(), None);
        }
    }
}

/// Answer reads until the association's next request has sequence `seq`
fn advance_sequence(harness: &mut MasterHarness<'_>, seq: u8) {
    for value in 0..seq {
        let seq = Sequence::new(value);
        let read = harness.read(class_0());
        harness.expect_write_and_respond(&class_0_request(seq), &empty_response(seq));
        assert_eq!(read.take(), Some(Ok(())));
    }
    harness.read_events.pop();
    harness.read_events.pop_ends();
    harness.assoc_events.pop();
}

fn check(history: &History) {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    advance_sequence(&mut harness, history.first);
    let mut run = Run::start(&mut harness, history.reader, history.control(0).seq);
    let mut unsolicited = 0_u8;

    for index in 0..history.sent() {
        if let Some(action) = history.fragments[index].unsolicited {
            // each with its own sequence and value, so none is a duplicate of the one before
            run.unsolicited(Sequence::new(unsolicited), i16::from(unsolicited), action);
            unsolicited = unsolicited.wrapping_add(1);
        }
        if history.abort.is_some_and(|abort| index > abort) {
            // the rest of a response whose read was aborted
            if history.deferred() != Some(index) {
                run.discarded(&history.bytes(index));
            }
            continue;
        }
        run.fragment(history, index);
    }
    run.expect_deadline();

    // the next read follows the read's request, whatever the fragments' sequences
    let next = Sequence::new(history.first.wrapping_add(1) & 0x0F);
    let mut probe = Run::start(&mut harness, Reader::Association, next);
    if let Some(deferred) = history.deferred() {
        // a continuation without FIR doesn't answer it, even with its sequence
        probe.discarded(&history.bytes(deferred));
    }
    probe.set_read_action(ReadAction::Continue);
    probe
        .harness
        .process_response(&read_fragment(next, true, true, false));
    probe.harness.expect_nothing_sent();
    let control = ControlField::response(next, true, true, false);
    probe.expect_read(&fragment_with_data(ReadType::SinglePoll), &[control]);
    probe.expect_ending(Some(Ok(())), next);
}

proptest! {
    #![proptest_config(proptest_config(64))]

    #[test]
    fn read_abort_histories_match_the_model(history in history()) {
        check(&history);
    }
}

// catches a read that fails for a request error reported after a fragment that delivered only a
// static value: values counted from events alone, or from the last fragment alone
#[test]
fn a_static_value_before_a_request_error_lets_the_read_succeed() {
    let fragment = |objects, iin2| Fragment {
        iin2,
        objects,
        con_if_last: false,
        unsolicited: None,
    };
    for reader in [Reader::Association, Reader::Own, Reader::Poll] {
        let history = History {
            reader,
            first: 0,
            fragments: vec![
                fragment(Objects::Static, 0),
                fragment(Objects::None, Iin2::OBJECT_UNKNOWN.value),
            ],
            abort: None,
            trailing: 0,
            defer: false,
        };
        assert_eq!(history.result(), Ok(()));
        check(&history);
    }
}
