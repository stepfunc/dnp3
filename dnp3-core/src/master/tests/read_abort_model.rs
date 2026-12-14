// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Generated histories of a read whose handler may abort it from `end_fragment`, checked fragment
//! by fragment against a model written from the read handler's contract: a fragment the handler
//! aborts the read on is confirmed if it asks to be, and then, once the confirm is written, the
//! read fails with `ReadAborted`, whatever the fragments delivered and whatever IIN2 request
//! errors they reported. Nothing the outstation sends of the response after that reaches a
//! handler or is confirmed, and the next request takes the sequence after the read's request,
//! however many fragments the response had (IEEE 1815-2012 4.3 rule 14). A read the handler
//! doesn't abort ends with its last fragment: it succeeds, with that fragment's sequence, unless
//! some fragment reported an IIN2 request error and none delivered a value, and then fails with
//! those errors. The model builds the errors it expects directly.
//!
//! `read_abort_histories_match_the_model` generates a user read through the association's handler,
//! one with a handler of its own (`read_with`), whose association handler always decides the
//! opposite, and a periodic poll. The read's request has a generated sequence, reached by answering
//! as many reads before it, and its response 1 to 20 fragments, each empty or with an analog
//! event or a static analog value, and sometimes IIN2 bits (IIN1 is always clear). In a quarter of
//! the cases every fragment is empty, so request errors decide how a read that isn't aborted
//! ends. Every fragment but the last asks for a confirm, as a valid response does, and the last
//! sometimes does. The handler aborts on no fragment, on any of them, on the last, or on the one
//! whose sequence is 15 or 0, so an abort lands just before or just after the sequence wraps;
//! after an abort the outstation sends any number of the response's remaining fragments anyway.
//! Unsolicited responses with data arrive between fragments, and the association's handler
//! sometimes aborts those, which changes nothing. Each case ends with a read requested at once,
//! whose request and answer show where the association's sequence went. Each fragment of the read
//! is handled without running the core, which shows what the master did before it wrote the
//! confirm, and then the core runs.
//!
//! Measured over 20 seeds, every run of 64 cases reaches an abort on the fragment with 15 followed
//! by the one with 0, on the one with 0 after a wrap, on a last fragment without a confirm, and
//! after request errors without values. A read that isn't aborted and fails for its request errors
//! is rarer, one or two a run, and some runs have none; `outcomes.rs` and the task model pin it.
//!
//! Not generated: malformed or rejected fragments, timeouts and session ends, which the task model
//! (`task_model.rs`) generates without an abort, and the startup integrity scan and event scans.
//! The examples in `read_abort.rs` pin a continuation that arrives during a link status check,
//! and what an aborted poll's rescheduling and an unsent confirm do is in the session's tests and
//! `outcomes.rs`.

use core::time::Duration;

use proptest::prelude::*;
use proptest::sample::Index;

use crate::app::{ControlField, FunctionCode, Iin, Iin1, Iin2, Sequence};
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorDetail;
use crate::master::session::core_harness::{create_association, MasterHarness};
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::{
    analog_event, class_0, class_0_request, empty_response, read_fragment, response,
    solicited_confirm, unsol_confirm, unsol_with_data,
};
use crate::master::tests::harness::{
    fragment_with_data, AssocInfoEvent, ReadEvent, ReadEventHandler, ReadEventQueue,
};
use crate::master::{ReadAction, ReadType, TaskError, TaskType};
use crate::util::test_support::proptest_config;

/// The period of the poll under test, longer than any case runs once the poll has started
const POLL_PERIOD: Duration = Duration::from_secs(60);

/// The most fragments a generated response has
const MAX_FRAGMENTS: usize = 20;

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

impl Reader {
    fn read_type(self) -> ReadType {
        match self {
            Reader::Association | Reader::Own => ReadType::SinglePoll,
            Reader::Poll => ReadType::PeriodicPoll,
        }
    }

    fn task_type(self) -> TaskType {
        match self {
            Reader::Association | Reader::Own => TaskType::UserRead,
            Reader::Poll => TaskType::PeriodicPoll,
        }
    }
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
            Objects::Static => vec![30, 2, 0x00, 0, 0, 0x01, 7, 0],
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
        let mut events = vec![ReadEvent::BeginFragment(read_type)];
        if self.has_value() {
            events.push(ReadEvent::AnalogInput);
        }
        events.push(ReadEvent::EndFragment(read_type));
        events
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
}

impl History {
    fn new(
        reader: Reader,
        mut fragments: Vec<Fragment>,
        empty: bool,
        abort_at: AbortAt,
        position: Index,
        first: u8,
        trailing: Index,
    ) -> Self {
        if empty {
            for fragment in &mut fragments {
                fragment.objects = Objects::None;
            }
        }
        let last = fragments.len().saturating_sub(1);
        let chosen = position.index(fragments.len());
        let at = u8::try_from(chosen).unwrap();
        let (abort, first) = match abort_at {
            AbortAt::Never => (None, first),
            AbortAt::Any => (Some(chosen), first),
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
        }
    }

    fn last(&self) -> usize {
        self.fragments.len().saturating_sub(1)
    }

    /// The sequence of fragment `index`
    fn seq(&self, index: usize) -> Sequence {
        let offset = u8::try_from(index).unwrap();
        Sequence::new(self.first.wrapping_add(offset) & 0x0F)
    }

    /// How many fragments the outstation sends
    fn sent(&self) -> usize {
        match self.abort {
            Some(abort) => abort.saturating_add(self.trailing).saturating_add(1),
            None => self.fragments.len(),
        }
    }

    /// Fragment `index` as the outstation sends it
    fn bytes(&self, index: usize) -> Vec<u8> {
        let fragment = self.fragments[index];
        let fin = index == self.last();
        let con = !fin || fragment.con_if_last;
        let control = ControlField::response(self.seq(index), index == 0, fin, con);
        let iin = Iin::new(Iin1::default(), Iin2::new(fragment.iin2));
        response(control, iin, &fragment.objects.bytes())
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
            1 => Just(AbortAt::Last),
            1 => Just(AbortAt::BeforeWrap),
            1 => Just(AbortAt::AfterWrap),
        ],
        any::<Index>(),
        0_u8..16,
        any::<Index>(),
    )
        .prop_map(
            |(reader, fragments, empty, abort_at, position, first, trailing)| {
                History::new(
                    reader, fragments, empty, abort_at, position, first, trailing,
                )
            },
        )
}

/// Who is told how the read ended, besides the application
enum Requester {
    Read(Slot<Result<(), TaskError>>),
    Own(Slot<Result<Box<ReadEventHandler>, TaskError>>),
    /// a poll tells only the application
    Poll,
}

impl Requester {
    /// What the requester was told since it was last asked
    fn take(&self) -> Option<Result<(), TaskError>> {
        match self {
            Requester::Read(slot) => slot.take(),
            Requester::Own(slot) => slot.take().map(|result| result.map(|_| ())),
            Requester::Poll => None,
        }
    }
}

/// What the read's fragments delivered and reported so far, and how it ends
#[derive(Default)]
struct Model {
    /// the IIN2 request errors of every fragment
    errors: u8,
    /// some fragment delivered a value
    values: bool,
}

impl Model {
    fn add(&mut self, fragment: Fragment) {
        self.errors |= fragment.iin2 & 0x07;
        self.values |= fragment.objects.has_value();
    }

    /// The result of a read that ends with a fragment its handler aborted it on, or not
    fn result(&self, aborted: bool) -> Result<(), TaskErrorDetail> {
        if aborted {
            return Err(TaskErrorDetail::ReadAborted);
        }
        if self.errors == 0 || self.values {
            return Ok(());
        }
        let iin = Iin::new(Iin1::default(), Iin2::new(self.errors));
        Err(TaskErrorDetail::RejectedByIin2(iin))
    }
}

/// The read under test, and the handlers and callbacks it's observed through
struct Run<'h, 'a> {
    harness: &'h mut MasterHarness<'a>,
    reader: Reader,
    requester: Requester,
    /// the read's own handler, if it has one
    own: Option<ReadEventQueue>,
    /// unsolicited responses sent so far
    unsolicited: u8,
}

impl Run<'_, '_> {
    /// End each fragment of the read with `action`; the association's handler, if it isn't the
    /// read's, ends each with the other action
    fn set_read_action(&mut self, action: ReadAction) {
        match &self.own {
            Some(own) => {
                own.set_action(action);
                let other = match action {
                    ReadAction::Continue => ReadAction::Abort,
                    ReadAction::Abort => ReadAction::Continue,
                };
                self.harness.read_events.set_action(other);
            }
            None => self.harness.read_events.set_action(action),
        }
    }

    /// Expect the read's handler to have received `read` and the association's, if it's another,
    /// `association`, since they were last checked
    fn expect_events(&mut self, read: &[ReadEvent], association: &[ReadEvent]) {
        match &mut self.own {
            Some(own) => {
                assert_eq!(own.pop(), read);
                assert_eq!(self.harness.read_events.pop(), association);
            }
            None => {
                let mut all = association.to_vec();
                all.extend_from_slice(read);
                assert_eq!(self.harness.read_events.pop(), all);
            }
        }
    }

    /// Expect the read to have ended with `ending`, if it's given, or not to have ended
    fn expect_ending(&mut self, ending: Option<Result<(), TaskErrorDetail>>, seq: Sequence) {
        let task = self.reader.task_type();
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
            Requester::Read(_) | Requester::Own(_) => reply,
        };
        assert_eq!(self.requester.take(), reply);
    }

    /// An unsolicited response with data, which the association's handler ends with `action`: it's
    /// confirmed and reported, and the read goes on as it was
    fn unsolicited(&mut self, action: ReadAction) {
        let seq = Sequence::new(self.unsolicited & 0x0F);
        let value = i16::from(self.unsolicited);
        self.unsolicited = self.unsolicited.wrapping_add(1);
        self.harness.read_events.set_action(action);
        self.harness
            .process_response(&unsol_with_data(seq, value, false));
        self.harness.expect_write(&unsol_confirm(seq));
        self.harness.expect_nothing_sent();
        self.expect_events(&[], &fragment_with_data(ReadType::Unsolicited));
        assert_eq!(
            self.harness.assoc_events.pop(),
            [AssocInfoEvent::Unsolicited(false, seq)]
        );
        assert_eq!(self.requester.take(), None);
    }
}

/// Answer reads until the association's next request has sequence `seq`
fn advance_sequence(harness: &mut MasterHarness<'_>, seq: u8) {
    for value in 0..seq {
        let seq = Sequence::new(value);
        let read = harness.read(class_0());
        harness.expect_write(&class_0_request(seq));
        harness.process_response(&empty_response(seq));
        assert_eq!(read.take(), Some(Ok(())));
    }
    harness.read_events.pop();
    harness.assoc_events.pop();
}

/// Start the read under test, with sequence `seq`
fn start(
    harness: &mut MasterHarness<'_>,
    reader: Reader,
    seq: Sequence,
) -> (Requester, Option<ReadEventQueue>) {
    let started = match reader {
        Reader::Association => (Requester::Read(harness.read(class_0())), None),
        Reader::Own => {
            let handler = ReadEventHandler::new();
            let own = handler.events();
            (
                Requester::Own(harness.read_with(class_0(), handler)),
                Some(own),
            )
        }
        Reader::Poll => {
            harness.add_poll(class_0(), POLL_PERIOD);
            harness.advance(POLL_PERIOD);
            (Requester::Poll, None)
        }
    };
    harness.expect_write(&class_0_request(seq));
    harness.expect_nothing_sent();
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::TaskStart(
            reader.task_type(),
            FunctionCode::Read,
            seq
        )]
    );
    started
}

fn check(history: &History) {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    advance_sequence(&mut harness, history.first);
    let (requester, own) = start(&mut harness, history.reader, history.seq(0));
    let mut run = Run {
        harness: &mut harness,
        reader: history.reader,
        requester,
        own,
        unsolicited: 0,
    };
    let read_type = history.reader.read_type();
    let mut model = Model::default();

    for index in 0..history.sent() {
        let fragment = history.fragments[index];
        if let Some(action) = fragment.unsolicited {
            run.unsolicited(action);
        }
        let seq = history.seq(index);
        let bytes = history.bytes(index);
        let con = index != history.last() || fragment.con_if_last;

        if history.abort.is_some_and(|abort| index > abort) {
            // the rest of a response whose read was aborted
            run.set_read_action(ReadAction::Continue);
            run.harness.process_response(&bytes);
            run.harness.expect_nothing_sent();
            run.expect_events(&[], &[]);
            run.expect_ending(None, seq);
            continue;
        }

        let aborted = history.abort == Some(index);
        let action = if aborted {
            ReadAction::Abort
        } else {
            ReadAction::Continue
        };
        run.set_read_action(action);
        model.add(fragment);
        let ending = (aborted || index == history.last()).then(|| model.result(aborted));

        // the handler receives the fragment as it's handled, and a read that ends with a fragment
        // that asks for a confirm ends only once the confirm is written
        run.harness.process_response_without_running(&bytes);
        run.expect_events(&fragment.objects.events(read_type), &[]);
        run.expect_ending(ending.filter(|_| !con), seq);

        run.harness.run();
        if con {
            run.harness.expect_write(&solicited_confirm(seq));
        }
        run.harness.expect_nothing_sent();
        run.expect_ending(ending.filter(|_| con), seq);
    }

    // the next read follows the read's request, whatever the fragments' sequences
    let next = Sequence::new(history.first.wrapping_add(1) & 0x0F);
    harness.read_events.set_action(ReadAction::Continue);
    let read = harness.read(class_0());
    harness.expect_write(&class_0_request(next));
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::TaskStart(
            TaskType::UserRead,
            FunctionCode::Read,
            next
        )]
    );
    harness.process_response(&read_fragment(next, true, true, false));
    harness.expect_nothing_sent();
    assert_eq!(
        harness.read_events.pop(),
        fragment_with_data(ReadType::SinglePoll)
    );
    assert_eq!(read.take(), Some(Ok(())));
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::TaskSuccess(
            TaskType::UserRead,
            FunctionCode::Read,
            next
        )]
    );
}

proptest! {
    #![proptest_config(proptest_config(64))]

    #[test]
    fn read_abort_histories_match_the_model(history in history()) {
        check(&history);
    }
}
