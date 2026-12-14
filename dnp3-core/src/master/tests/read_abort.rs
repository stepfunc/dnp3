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
//! How an aborted read whose confirm is left unsent settles is in `outcomes`. Generated histories
//! of aborted reads are checked against a model in `read_abort_model`.

use core::time::Duration;

use crate::app::{ControlField, FunctionCode, Iin, Iin1, Iin2, Sequence};
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorDetail;
use crate::master::session::core_harness::{create_association, MasterHarness};
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::{
    class_0, class_0_request, read_fragment, response, solicited_confirm, unsol_confirm,
    unsol_with_data,
};
use crate::master::tests::harness::{
    fragment_with_data, AssocInfoEvent, ReadEvent, ReadEventHandler,
};
use crate::master::tests::outcomes::OUTSTATION;
use crate::master::{ReadAction, ReadType, TaskError, TaskType};

/// The error of a read its handler aborted
fn aborted() -> TaskError {
    TaskErrorDetail::ReadAborted.into()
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
// fragment: the rest of the response would reach the handler. And an abort that leaves the master
// unable to run the next read, which takes the next sequence
#[test]
fn a_read_aborted_on_a_middle_fragment_with_con_confirms_it_then_fails_and_goes_idle() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let read = start_read(&mut harness);
    let first = Sequence::default();
    // FIR and CON without FIN: more fragments follow
    harness.process_response(&read_fragment(first, true, false, true));
    harness.expect_write(&solicited_confirm(first));
    assert_eq!(
        harness.read_events.pop(),
        fragment_with_data(ReadType::SinglePoll)
    );

    harness.read_events.set_action(ReadAction::Abort);
    // CON alone: more fragments would follow
    let second = Sequence::new(1);
    harness.process_response(&read_fragment(second, false, false, true));

    harness.expect_write(&solicited_confirm(second));
    assert_eq!(read.take(), Some(Err(aborted())));
    assert_eq!(
        harness.read_events.pop(),
        fragment_with_data(ReadType::SinglePoll)
    );
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::TaskFailure(TaskType::UserRead, aborted())]
    );
    assert_eq!(harness.deadline(), None);

    // the response's next fragment finds no read
    harness.read_events.set_action(ReadAction::Continue);
    harness.process_response(&read_fragment(Sequence::new(2), false, true, false));
    assert_eq!(harness.read_events.pop(), []);
    harness.expect_nothing_sent();

    // the next read takes the sequence after the aborted one's, and its response completes it
    let next = harness.read(class_0());
    harness.expect_write(&class_0_request(second));
    harness.process_response(&read_fragment(second, true, true, false));
    assert_eq!(next.take(), Some(Ok(())));
}

// catches an abort checked after the outcome of a read that delivered data without IIN2 errors,
// which succeeds: the read the handler aborted on its final fragment would be reported as a success
#[test]
fn a_read_aborted_on_its_final_fragment_without_con_fails_though_it_delivered_data() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let read = start_read(&mut harness);

    harness.read_events.set_action(ReadAction::Abort);
    // FIR and FIN without CON
    harness.process_response(&read_fragment(Sequence::default(), true, true, false));

    harness.expect_nothing_sent();
    assert_eq!(read.take(), Some(Err(aborted())));
    assert_eq!(
        harness.read_events.pop(),
        fragment_with_data(ReadType::SinglePoll)
    );
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::TaskFailure(TaskType::UserRead, aborted())]
    );
}

// catches an abort ignored on a fragment that delivered no values: the read would go on to wait
// for the rest of the response, or its fragment would go unconfirmed
#[test]
fn a_read_aborted_on_an_empty_fragment_that_isnt_the_last_confirms_it_and_fails() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let read = start_read(&mut harness);
    let seq = Sequence::default();

    harness.read_events.set_action(ReadAction::Abort);
    // FIR and CON without FIN, and no objects
    let control = ControlField::response(seq, true, false, true);
    harness.process_response(&response(control, Iin::default(), &[]));

    harness.expect_write(&solicited_confirm(seq));
    assert_eq!(read.take(), Some(Err(aborted())));
    assert_eq!(
        harness.read_events.pop(),
        [
            ReadEvent::BeginFragment(ReadType::SinglePoll),
            ReadEvent::EndFragment(ReadType::SinglePoll),
        ]
    );
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::TaskFailure(TaskType::UserRead, aborted())]
    );
    assert_eq!(harness.deadline(), None);
}

// catches an abort ignored for a periodic poll, on a final fragment with CON, or on one reporting
// an IIN2 request error, which an automatic read otherwise succeeds with: the poll would be
// reported as a success, or its response left unconfirmed
#[test]
fn a_periodic_poll_aborted_on_its_final_fragment_with_con_and_an_iin2_error_fails() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let period = Duration::from_secs(1);
    harness.add_poll(class_0(), period);
    harness.advance(period);
    let seq = Sequence::default();
    harness.expect_write(&class_0_request(seq));
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::TaskStart(
            TaskType::PeriodicPoll,
            FunctionCode::Read,
            seq
        )]
    );

    harness.read_events.set_action(ReadAction::Abort);
    // FIR, FIN and CON, with IIN2.1, object unknown, and no objects
    let control = ControlField::response(seq, true, true, true);
    let iin = Iin::new(Iin1::default(), Iin2::OBJECT_UNKNOWN);
    harness.process_response(&response(control, iin, &[]));

    harness.expect_write(&solicited_confirm(seq));
    assert_eq!(
        harness.read_events.pop(),
        [
            ReadEvent::BeginFragment(ReadType::PeriodicPoll),
            ReadEvent::EndFragment(ReadType::PeriodicPoll),
        ]
    );
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::TaskFailure(
            TaskType::PeriodicPoll,
            aborted()
        )]
    );
}

// catches the next fragment of a response its read handler aborted, which arrives as the master
// waits for the reply to a link status check of the same outstation queued behind the read, taken
// as that outstation's answer: the check would fail though the outstation answers it
#[test]
fn a_continuation_of_an_aborted_response_doesnt_fail_the_link_status_check_that_follows() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let read = start_read(&mut harness);
    let check = harness.check_link_status();
    let first = Sequence::default();

    harness.read_events.set_action(ReadAction::Abort);
    // FIR and CON without FIN: more fragments follow
    harness.process_response(&read_fragment(first, true, false, true));
    harness.expect_write(&solicited_confirm(first));
    harness.expect_link_status_request();
    assert_eq!(read.take(), Some(Err(aborted())));
    harness.read_events.pop();
    harness.assoc_events.pop();

    // the aborted response's next fragment, without FIR
    harness.process_response(&read_fragment(Sequence::new(1), false, true, true));
    harness.expect_nothing_sent();
    assert_eq!(harness.read_events.pop(), []);
    assert_eq!(check.take(), None);

    harness.process_link_status_from(OUTSTATION);
    assert_eq!(check.take(), Some(Ok(())));
}

// catches the abort of a read with a handler of its own that is lost on the way back, or taken
// from the association's handler instead
#[test]
fn a_read_with_its_own_handler_is_aborted_by_that_handler() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let reader = ReadEventHandler::new();
    let mut events = reader.events();
    events.set_action(ReadAction::Abort);

    let read = harness.read_with(class_0(), reader);
    harness.expect_write(&class_0_request(Sequence::default()));
    harness.process_response(&read_fragment(Sequence::default(), true, true, false));

    assert_eq!(read.take().unwrap().err(), Some(aborted()));
    assert_eq!(events.pop(), fragment_with_data(ReadType::SinglePoll));
    assert_eq!(harness.read_events.pop(), []);
}

// catches an abort from the handler of an unsolicited response that fails the read in progress,
// or leaves the response unconfirmed or unreported
#[test]
fn an_abort_from_an_unsolicited_response_changes_nothing() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let read = start_read(&mut harness);

    harness.read_events.set_action(ReadAction::Abort);
    let unsolicited = Sequence::new(3);
    harness.process_response(&unsol_with_data(unsolicited, 7, false));

    harness.expect_write(&unsol_confirm(unsolicited));
    assert_eq!(
        harness.read_events.pop(),
        fragment_with_data(ReadType::Unsolicited)
    );
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::Unsolicited(false, unsolicited)]
    );
    assert_eq!(read.take(), None);

    harness.read_events.set_action(ReadAction::Continue);
    harness.process_response(&read_fragment(Sequence::default(), true, true, false));
    assert_eq!(read.take(), Some(Ok(())));
}
