// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A read handler that aborts a read from `end_fragment`: the master confirms the fragment if it
//! asks for a confirm, fails the read with `ReadAborted` whatever it delivered, and goes idle, so
//! the rest of the response reaches no one. The decision is ignored for an unsolicited response.
//!
//! How an aborted poll or automatic scan is rescheduled after slow read callbacks runs on the
//! session's own tests, whose clock a callback can move.

use crate::app::{FunctionCode, Sequence};
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorDetail;
use crate::master::session::core_harness::{create_association, MasterHarness};
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::{
    class_0, class_0_request, read_fragment, solicited_confirm, unsol_confirm, unsol_with_data,
};
use crate::master::tests::harness::{AssocInfoEvent, ReadEvent, ReadEventHandler};
use crate::master::tests::outcomes::OUTSTATION;
use crate::master::{ReadAction, ReadType, TaskError, TaskType};

/// The error of a read its handler aborted
fn aborted() -> TaskError {
    TaskErrorDetail::ReadAborted.into()
}

/// The callbacks of a user read's fragment with one analog input
fn one_fragment() -> [ReadEvent; 3] {
    [
        ReadEvent::BeginFragment(ReadType::SinglePoll),
        ReadEvent::AnalogInput,
        ReadEvent::EndFragment(ReadType::SinglePoll),
    ]
}

/// Read class 0 in `harness`, whose association is quiet and has made no request, expecting the
/// READ with the first sequence; the start of the read is examined
fn start_read(harness: &mut MasterHarness<'_>) -> Slot<Result<(), TaskError>> {
    let read = harness.read(class_0());
    harness.expect_write(&class_0_request(Sequence::default()));
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::TaskStart(
            TaskType::UserRead,
            FunctionCode::Read,
            Sequence::default()
        )]
    );
    read
}

// catches an aborted fragment that isn't confirmed though it asks to be, a read that goes on to
// wait for the next fragment, one reported as a success, or an abort taken only on the first
// fragment: the rest of the response would reach the handler
#[test]
fn a_read_aborted_on_a_middle_fragment_with_con_confirms_it_then_fails_and_goes_idle() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let read = start_read(&mut harness);
    let first = Sequence::default();
    // FIR and CON without FIN: more fragments follow
    harness.process_response(&read_fragment(first, true, false, true));
    harness.expect_write(&solicited_confirm(first));
    assert_eq!(harness.read_events.pop(), one_fragment());

    harness.read_action.set(ReadAction::Abort);
    // CON alone: more fragments would follow
    let second = Sequence::new(1);
    harness.process_response(&read_fragment(second, false, false, true));

    harness.expect_write(&solicited_confirm(second));
    assert_eq!(read.take(), Some(Err(aborted())));
    assert_eq!(harness.read_events.pop(), one_fragment());
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::TaskFailure(TaskType::UserRead, aborted())]
    );
    assert_eq!(harness.deadline(), None);

    // the response's next fragment finds no read
    harness.read_action.set(ReadAction::Continue);
    harness.process_response(&read_fragment(Sequence::new(2), false, true, false));
    assert_eq!(harness.read_events.pop(), []);
    harness.expect_nothing_sent();
}

// catches an abort checked after the outcome of a read that delivered data without IIN2 errors,
// which succeeds: the read the handler aborted on its final fragment would be reported as a success
#[test]
fn a_read_aborted_on_its_final_fragment_without_con_fails_though_it_delivered_data() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let read = start_read(&mut harness);

    harness.read_action.set(ReadAction::Abort);
    // FIR and FIN without CON
    harness.process_response(&read_fragment(Sequence::default(), true, true, false));

    harness.expect_nothing_sent();
    assert_eq!(read.take(), Some(Err(aborted())));
    assert_eq!(harness.read_events.pop(), one_fragment());
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::TaskFailure(TaskType::UserRead, aborted())]
    );
}

// catches a late continuation of the aborted response taken as the first fragment of the next
// read's response: after an abort on the first fragment, the continuation has the sequence of the
// next request, and would reach the handler and complete that read
#[test]
fn a_late_continuation_of_an_aborted_response_never_reaches_the_next_read() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let read = start_read(&mut harness);
    let first = Sequence::default();
    harness.read_action.set(ReadAction::Abort);
    harness.process_response(&read_fragment(first, true, false, true));
    harness.expect_write(&solicited_confirm(first));
    assert_eq!(read.take(), Some(Err(aborted())));
    harness.read_events.pop();
    harness.assoc_events.pop();

    harness.read_action.set(ReadAction::Continue);
    let next = harness.read(class_0());
    let next_seq = Sequence::new(1);
    harness.expect_write(&class_0_request(next_seq));
    // the aborted response's next fragment, without FIR, with the next read's sequence
    harness.process_response(&read_fragment(next_seq, false, true, false));
    assert_eq!(harness.read_events.pop(), []);
    assert_eq!(next.take(), None);

    harness.process_response(&read_fragment(next_seq, true, true, false));
    assert_eq!(next.take(), Some(Ok(())));
    assert_eq!(harness.read_events.pop(), one_fragment());
}

// catches the abort of a read with a handler of its own that is lost on the way back, or taken
// from the association's handler instead
#[test]
fn a_read_with_its_own_handler_is_aborted_by_that_handler() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let reader = ReadEventHandler::new();
    let mut events = reader.events();
    reader.action().set(ReadAction::Abort);

    let read = harness.read_with(class_0(), reader);
    harness.expect_write(&class_0_request(Sequence::default()));
    harness.process_response(&read_fragment(Sequence::default(), true, true, false));

    assert_eq!(read.take(), Some(Err(aborted())));
    assert_eq!(events.pop(), one_fragment());
    assert_eq!(harness.read_events.pop(), []);
}

// catches an abort from the handler of an unsolicited response that fails the read in progress,
// or leaves the response unconfirmed or unreported
#[test]
fn an_abort_from_an_unsolicited_response_changes_nothing() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let read = start_read(&mut harness);

    harness.read_action.set(ReadAction::Abort);
    let unsolicited = Sequence::new(3);
    harness.process_response(&unsol_with_data(unsolicited, 7, false));

    harness.expect_write(&unsol_confirm(unsolicited));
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
        [AssocInfoEvent::Unsolicited(false, unsolicited)]
    );
    assert_eq!(read.take(), None);

    harness.read_action.set(ReadAction::Continue);
    harness.process_response(&read_fragment(Sequence::default(), true, true, false));
    assert_eq!(read.take(), Some(Ok(())));
}

// catches a read aborted on a fragment that isn't its last which fails for the removal of its
// association while the fragment's confirm is staged: the abort, which ended the read, is what its
// requester is told, and only its requester, since the association is gone
#[test]
fn a_read_aborted_with_its_confirm_staged_reports_the_abort_when_its_association_is_removed() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let read = start_read(&mut harness);
    let seq = Sequence::default();

    harness.read_action.set(ReadAction::Abort);
    // FIR and CON without FIN: the confirm is staged, not written
    harness.process_response_without_running(&read_fragment(seq, true, false, true));
    harness.read_events.pop();
    harness.remove_association(OUTSTATION);

    harness.expect_nothing_sent();
    assert_eq!(read.take(), Some(Err(aborted())));
    assert_eq!(harness.assoc_events.pop(), []);
}
