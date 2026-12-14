// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! How a session ends however the I/O loop ends it: a session begun after one that was abandoned,
//! whose task in progress alone failed, or that is still communicating, ends that one first; a
//! failed task in progress stops the master; and work that outlives its association never reaches
//! an association added at its address since. The property at the end,
//! `sessions_of_several_associations_follow_the_lifecycle_model`, checks the requests of one to
//! three associations against a model across removals, re-adds and session ends: each completes
//! exactly once, with the result the model gives it

use alloc::collections::VecDeque;
use core::num::NonZeroU16;
use core::time::Duration;

use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

use crate::app::control::{Group12Var1, OpType};
use crate::app::{ControlField, Iin, Iin1, Iin2, Period, Sequence};
use crate::driver::PhysAddr;
use crate::link::EndpointAddress;
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorDetail;
use crate::master::request::CommandSupport;
use crate::master::session::core_harness::{
    create_association, link_status_request_from, session_ends, MasterHarness, TestMaster,
    Transmission,
};
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::*;
use crate::master::tests::harness::{AssocInfoEventQueue, ReadEventQueue, TestApp, OTHER};
use crate::master::tests::outcomes::OUTSTATION;
use crate::master::{CommandBuilder, CommandHeaders, CommandMode, TaskError};
use crate::util::clock::MonotonicTime;
use crate::util::end::EndReason;
use crate::util::test_support::{named_case, proptest_config, Sent};

// catches a removal that leaves the removed association's read waiting: the response to it would
// complete it successfully, and reach the application added at that address since, which never
// asked for it. And a response for the removed read that reaches the replacement anyway, whose
// DEVICE_RESTART would start a WRITE to clear it, or that doesn't end the read's response window
// because it asks for a confirm, which would leave the window's deadline
#[test]
fn a_response_for_a_removed_association_never_reaches_one_added_at_its_address() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, mut seq) = master.started();
    let read = harness.read(class_0());
    let read_seq = seq.increment();
    harness.expect_write(&class_0_request(read_seq));
    harness.assoc_events.pop();

    harness.remove_association(OUTSTATION);
    let replacement = TestApp::new();
    let (mut read_events, mut assoc_events) =
        (replacement.read_events(), replacement.assoc_events());
    harness
        .add_association(OUTSTATION, AssociationConfig::quiet(), replacement)
        .unwrap();
    // FIR, FIN and CON, with DEVICE_RESTART
    let control = ControlField::response(read_seq, true, true, true);
    let restart = Iin::new(Iin1::new(0x80), Iin2::new(0x00));
    harness.process_response(&response(control, restart, &[]));

    assert_eq!(
        read.take(),
        Some(Err(TaskErrorDetail::NoSuchAssociation(OUTSTATION).into()))
    );
    assert_eq!(read_events.pop(), []);
    assert_eq!(assoc_events.pop(), []);
    harness.expect_nothing_sent();
    assert_eq!(harness.deadline(), None);
}

/// A CROB that latches output 3 on
fn crob() -> CommandHeaders {
    CommandBuilder::single_header_u16(Group12Var1::from_op_type(OpType::LatchOn), 3)
}

/// Remove the association, and add another at its address with `config`, returning its read and
/// association callbacks
fn replaced(
    harness: &mut MasterHarness,
    config: AssociationConfig,
) -> (ReadEventQueue, AssocInfoEventQueue) {
    harness.remove_association(OUTSTATION);
    let replacement = TestApp::new();
    let events = (replacement.read_events(), replacement.assoc_events());
    harness
        .add_association(OUTSTATION, config, replacement)
        .unwrap();
    events
}

// catches a transmission offered and dropped unwritten that is offered again after its association
// was removed, so the removed association's command would go out, possibly to its old peer, and
// report success to its requester
#[test]
fn an_unwritten_command_of_a_removed_association_is_never_written() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, _) = master.started();
    harness.assoc_events.pop();
    let command = harness.operate_no_ack_unwritten(crob());
    let (_, mut assoc_events) = replaced(&mut harness, AssociationConfig::quiet());

    harness.expect_nothing_sent();
    assert_eq!(
        command.take(),
        Some(Err(TaskErrorDetail::NoSuchAssociation(OUTSTATION).into()))
    );
    assert_eq!(assoc_events.pop(), []);
}

// catches a removal that leaves the removed association's link status check waiting: the answer
// to its request would complete the check successfully
#[test]
fn a_link_status_answer_for_a_removed_association_fails_its_check() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, _) = master.started();
    let check = harness.check_link_status();
    harness.expect_link_status_request();
    replaced(&mut harness, AssociationConfig::quiet());

    harness.process_link_status_from(OUTSTATION);
    assert_eq!(
        check.take(),
        Some(Err(TaskErrorDetail::NoSuchAssociation(OUTSTATION).into()))
    );
    harness.expect_nothing_sent();
}

// catches input that credits link activity to no one while it answers a request of a removed
// association: like any input from that address, the late response puts off the keep-alive of the
// association added there since
#[test]
fn a_late_response_for_a_removed_association_puts_off_its_replacements_keep_alive() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, mut seq) = master.started();
    let read = harness.read(class_0());
    let read_seq = seq.increment();
    harness.expect_write(&class_0_request(read_seq));
    let keep_alive = Period::from_secs(1);
    replaced(
        &mut harness,
        AssociationConfig::quiet().keep_alive(Some(keep_alive)),
    );

    harness.advance(Duration::from_millis(500));
    harness.process_response(&empty_response(read_seq));
    assert_eq!(
        read.take(),
        Some(Err(TaskErrorDetail::NoSuchAssociation(OUTSTATION).into()))
    );
    harness.expect_silence_for(Duration::from_millis(999));
    harness.advance(Duration::from_millis(1));
    harness.expect_link_status_request();
}

// catches a transmission staged by input and never offered, which goes out after its association
// was removed: the OPERATE of a removed association's SELECT would reach its outstation
#[test]
fn a_staged_request_of_a_removed_association_is_never_written() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, _) = master.started();
    let command = harness.operate(CommandMode::SelectBeforeOperate, crob());
    let Some(Transmission {
        sent: Sent::Fragment(select),
        ..
    }) = harness.next_transmission()
    else {
        panic!("expected the SELECT");
    };
    harness.assoc_events.pop();
    // the echo of the SELECT, which stages the OPERATE
    let echo = [&[0xC0 | (select[0] & 0x0F), 0x81, 0x00, 0x00], &select[2..]].concat();
    harness.process_response_without_running(&echo);
    replaced(&mut harness, AssociationConfig::quiet());

    harness.expect_nothing_sent();
    let removed = TaskErrorDetail::NoSuchAssociation(OUTSTATION);
    assert_eq!(command.take(), Some(Err(removed.into())));
}

// catches a response window, kept for a removed link check's request, that holds back the confirm
// its replacement owes for an unsolicited response it accepted. And a removed check failed by that
// response as though it were unexpected, rather than as removed
#[test]
fn a_replacement_confirms_its_unsolicited_response_while_a_removed_link_check_waits() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, _) = master.started();
    let check = harness.check_link_status();
    harness.expect_link_status_request();
    replaced(&mut harness, AssociationConfig::quiet());

    let unsolicited = Sequence::default();
    harness.process_response(&unsol_null(unsolicited, false));
    harness.expect_write(&unsol_confirm(unsolicited));
    // the removed check's requester hears that its association was removed, not that the
    // replacement's response was unexpected
    assert_eq!(
        check.take(),
        Some(Err(TaskErrorDetail::NoSuchAssociation(OUTSTATION).into()))
    );
}

// catches a removal that keeps an unsolicited confirm staged for the removed association while no
// task is in progress: it would go to the association added at the address since, which never
// received the response it confirms
#[test]
fn an_unwritten_unsolicited_confirm_of_a_removed_association_is_never_written() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, _) = master.started();
    harness.assoc_events.pop();
    harness.process_response_without_running(&unsol_null(Sequence::default(), false));
    replaced(&mut harness, AssociationConfig::quiet());

    harness.expect_nothing_sent();
}

// catches a dropped unsolicited confirm that fails the task the master goes on with: removing the
// association whose response it confirms would fail another association's read, which waits for a
// response of its own
#[test]
fn removing_an_association_withdraws_its_unsolicited_confirm_and_leaves_anothers_read() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, mut seq) = master.started();
    harness
        .add_association(OTHER, AssociationConfig::quiet(), TestApp::new())
        .unwrap();
    harness.assoc_events.pop();
    let read = harness.read(class_0());
    let read_seq = seq.increment();
    harness.expect_write(&class_0_request(read_seq));
    harness.process_response_from_without_running(OTHER, &unsol_null(Sequence::default(), false));
    harness.remove_association(OTHER);

    harness.expect_nothing_sent();
    assert_eq!(read.take(), None);
    harness.process_response(&empty_response(read_seq));
    assert_eq!(read.take(), Some(Ok(())));
}

// catches a removal that fails the task behind a staged confirm whatever association was removed:
// removing another association would fail the read whose first fragment the confirm answers, which
// goes on to wait for its next fragment once the confirm is written
#[test]
fn removing_another_association_leaves_a_read_whose_confirm_is_staged() {
    let mut master = quiet();
    let mut harness = with_other(&mut master);
    let read = harness.read(class_0());
    let mut seq = Sequence::default();
    let first = seq.increment();
    harness.expect_write(&class_0_request(first));
    // FIR and CON without FIN: more fragments follow, and the outstation asks for a confirm
    let control = ControlField::response(first, true, false, true);
    harness.process_response_without_running(&response(control, Iin::default(), &[]));
    harness.remove_association(OTHER);

    harness.expect_write(&solicited_confirm(first));
    assert_eq!(read.take(), None);
    let last = ControlField::response(seq, false, true, false);
    harness.process_response(&response(last, Iin::default(), &[]));
    assert_eq!(read.take(), Some(Ok(())));
}

// catches a removal that keeps a task's confirm staged for the removed association: the confirm of
// its response would still go out. The read, which that response finished, completes
#[test]
fn an_unwritten_confirm_of_a_removed_associations_response_is_never_written() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, mut seq) = master.started();
    let read = harness.read(class_0());
    let read_seq = seq.increment();
    harness.expect_write(&class_0_request(read_seq));
    harness.assoc_events.pop();
    // FIR, FIN and CON: the response asks to be confirmed
    harness.process_response_without_running(&[0xE0 | read_seq.value(), 0x81, 0x00, 0x00]);
    replaced(&mut harness, AssociationConfig::quiet());

    harness.expect_nothing_sent();
    assert_eq!(read.take(), Some(Ok(())));
}

// catches a removal that leaves the task in progress as it was, rather than failing it before the
// removal returns: a read and a link status check would fail only when their answer came, or
// their deadline passed, and any of them, a staged request too, no sooner than the next poll
#[test]
fn removing_an_association_fails_its_task_in_progress_at_once() {
    named_case("waiting read", || {
        let mut master = create_association(AssociationConfig::default());
        let (mut harness, mut seq) = master.started();
        let read = harness.read(class_0());
        harness.expect_write(&class_0_request(seq.increment()));
        harness.remove_association_without_running(OUTSTATION);
        assert_eq!(read.take(), Some(Err(removed())));
    });
    named_case("staged request", || {
        let mut master = create_association(AssociationConfig::default());
        let (mut harness, _) = master.started();
        let command = harness.operate(CommandMode::SelectBeforeOperate, crob());
        let Some(Transmission {
            sent: Sent::Fragment(select),
            ..
        }) = harness.next_transmission()
        else {
            panic!("expected the SELECT");
        };
        // the echo of the SELECT, which stages the OPERATE
        let echo = [&[0xC0 | (select[0] & 0x0F), 0x81, 0x00, 0x00], &select[2..]].concat();
        harness.process_response_without_running(&echo);
        harness.remove_association_without_running(OUTSTATION);
        let removed = TaskErrorDetail::NoSuchAssociation(OUTSTATION);
        assert_eq!(command.take(), Some(Err(removed.into())));
    });
    named_case("link status check", || {
        let mut master = create_association(AssociationConfig::default());
        let (mut harness, _) = master.started();
        let check = harness.check_link_status();
        harness.expect_link_status_request();
        harness.remove_association_without_running(OUTSTATION);
        assert_eq!(check.take(), Some(Err(removed())));
    });
}

/// The error of a task whose association was removed
fn removed() -> TaskError {
    TaskErrorDetail::NoSuchAssociation(OUTSTATION).into()
}

// catches a removal that ends the response window of a request already written: the replacement's
// COLD_RESTART, which restarts the sequence, would go out while the removed association's read
// still waits for its answer, and that answer would be taken as the restart's
#[test]
fn a_replacements_request_waits_for_the_answer_to_the_removed_associations_request() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let read = harness.read(class_0());
    let read_seq = Sequence::default();
    harness.expect_write(&class_0_request(read_seq));
    replaced(&mut harness, AssociationConfig::quiet());
    assert_eq!(read.take(), Some(Err(removed())));
    let restart = harness.cold_restart();
    harness.expect_nothing_sent();

    // the answer to the removed read, with the sequence the restart will have
    harness.process_response(&empty_response(read_seq));
    let Some(Transmission {
        sent: Sent::Fragment(request),
        ..
    }) = harness.next_transmission()
    else {
        panic!("expected the restart");
    };
    assert_eq!(request[..2], [0xC0, 0x0D]);
    assert_eq!(restart.take(), None);
}

// catches a removal that ends the response window of a request already written: another
// association's queued read would go out at once, while the removed outstation may still answer
#[test]
fn another_associations_request_waits_out_the_removed_associations_deadline() {
    let mut master = quiet();
    let mut harness = with_other(&mut master);
    let _read = harness.read(class_0());
    harness.expect_write(&class_0_request(Sequence::default()));
    let other = harness.association(OTHER).read(class_0());
    harness.remove_association(OUTSTATION);

    // the harness's response timeout of 1 s from the removed read's request
    harness.expect_silence_for(Duration::from_millis(999));
    harness.advance(Duration::from_millis(1));
    harness.expect_write_to(OTHER, &class_0_request(Sequence::default()));
    assert_eq!(other.take(), None);
}

// catches a removed read's response window that restarts its deadline at the removal, that ends
// on another outstation's solicited response, or on an unsolicited response from another
// outstation, or after its confirm: another association's queued read would go out before the
// removed read's deadline, while the removed outstation may still answer
#[test]
fn a_removed_tasks_response_window_lasts_to_its_deadline_whatever_else_arrives() {
    let mut master = quiet();
    let mut harness = with_other(&mut master);
    let _read = harness.read(class_0());
    harness.expect_write(&class_0_request(Sequence::default()));
    let queued = harness.association(OTHER).read(class_0());
    // input partway through the read's timeout, which the removal can take as the time it's made
    harness.advance(Duration::from_millis(400));
    let mut unsolicited = Sequence::default();
    harness.process_response_from(OTHER, &unsol_null(unsolicited, false));
    harness.expect_write_to(OTHER, &unsol_confirm(unsolicited));
    harness.remove_association(OUTSTATION);

    harness.advance(Duration::from_millis(50));
    harness.process_response_from(OTHER, &empty_response(Sequence::default()));
    harness.expect_nothing_sent();
    harness.advance(Duration::from_millis(50));
    unsolicited.increment();
    harness.process_response_from(OTHER, &unsol_null(unsolicited, false));
    harness.expect_write_to(OTHER, &unsol_confirm(unsolicited));

    // the harness's response timeout of 1 s from the removed read's request
    harness.expect_silence_for(Duration::from_millis(499));
    harness.advance(Duration::from_millis(1));
    harness.expect_write_to(OTHER, &class_0_request(Sequence::default()));
    assert_eq!(queued.take(), None);
}

// catches a response window that doesn't end on the answer the removed task waited for: another
// association's queued read would wait out the removed one's deadline after a link status answer
// to a link check, or a malformed fragment that would have failed a read
#[test]
fn a_removed_tasks_response_window_ends_on_its_answer() {
    named_case("link status answer", || {
        let mut master = quiet();
        let mut harness = with_other(&mut master);
        let _check = harness.check_link_status();
        harness.expect_link_status_request();
        let _other = harness.association(OTHER).read(class_0());
        harness.remove_association(OUTSTATION);
        harness.process_link_status_from(OUTSTATION);
        harness.expect_write_to(OTHER, &class_0_request(Sequence::default()));
    });
    named_case("malformed fragment", || {
        let mut master = quiet();
        let mut harness = with_other(&mut master);
        let _read = harness.read(class_0());
        harness.expect_write(&class_0_request(Sequence::default()));
        let _other = harness.association(OTHER).read(class_0());
        harness.remove_association(OUTSTATION);
        // a response cut short before its IIN
        harness.process_response(&[0xC0, 0x81]);
        harness.expect_write_to(OTHER, &class_0_request(Sequence::default()));
    });
}

// catches a removed task's response window that a link-layer message other than the removed
// outstation's LINK_STATUS ends: a LINK_STATUS from another outstation, or the removed outstation's
// own REQUEST_LINK_STATUS. Another association's queued read would go out before the removed read's
// deadline, while the removed outstation may still answer
#[test]
fn a_removed_tasks_response_window_lasts_past_link_messages_that_are_not_its_answer() {
    for from_other in [true, false] {
        named_case(format!("from other: {from_other}"), || {
            let mut master = quiet();
            let mut harness = with_other(&mut master);
            let _read = harness.read(class_0());
            harness.expect_write(&class_0_request(Sequence::default()));
            let queued = harness.association(OTHER).read(class_0());
            harness.remove_association(OUTSTATION);

            if from_other {
                harness.process_link_status_from(OTHER);
            } else {
                // which the link layer answers
                let request = link_status_request_from(OUTSTATION);
                assert_eq!(harness.receive_raw(&request, PhysAddr::NONE).len(), 1);
            }
            // the harness's response timeout of 1 s from the removed read's request
            harness.expect_silence_for(Duration::from_millis(999));
            harness.advance(Duration::from_millis(1));
            harness.expect_write_to(OTHER, &class_0_request(Sequence::default()));
            assert_eq!(queued.take(), None);
        });
    }
}

// catches a removed task's response window that a malformed fragment from another outstation
// ends: the request of the association added at the removed one's address would go out while the
// removed outstation may still answer
#[test]
fn a_removed_tasks_response_window_lasts_past_another_outstations_malformed_fragment() {
    let mut master = quiet();
    let mut harness = master.begin();
    let read = harness.read(class_0());
    harness.expect_write(&class_0_request(Sequence::default()));
    replaced(&mut harness, AssociationConfig::quiet());
    assert_eq!(read.take(), Some(Err(removed())));
    let waiting = harness.read(class_0());

    // a response cut short before its IIN
    harness.process_response_from(OTHER, &[0xC0, 0x81]);
    // the harness's response timeout of 1 s from the removed read's request
    harness.expect_silence_for(Duration::from_millis(999));
    harness.advance(Duration::from_millis(1));
    harness.expect_write(&class_0_request(Sequence::default()));
    assert_eq!(waiting.take(), None);
}

/// A session of `master`, from [`quiet`], with a second association at [`OTHER`]
fn with_other(master: &mut TestMaster) -> MasterHarness<'_> {
    let mut harness = master.begin();
    harness
        .add_association(OTHER, AssociationConfig::quiet(), TestApp::new())
        .unwrap();
    harness
}

/// A session of `master`, from [`quiet`], whose read of its association waits, with a read of
/// [`OTHER`] queued behind it, and an unsolicited response from [`OTHER`] handled, whose confirm
/// is staged. Returns the reads
fn anothers_confirm_staged_behind_a_read(
    master: &mut TestMaster,
) -> (MasterHarness<'_>, [Slot<Result<(), TaskError>>; 2]) {
    let mut harness = with_other(master);
    let read = harness.read(class_0());
    harness.expect_write(&class_0_request(Sequence::default()));
    let queued = harness.association(OTHER).read(class_0());
    harness.process_response_from_without_running(OTHER, &unsol_null(Sequence::default(), false));
    (harness, [read, queued])
}

// catches a removal that drops another association's unsolicited confirm because the task the
// master goes on with after it is the removed one's: the other outstation would never get the
// confirm it asked for. One that formats the confirm again, which changes its transport sequence,
// so a frame offered and partly written would be finished with other bytes. And one that ends the
// removed read's response window with its task: the queued read would go out right after the
// confirm. Staged, and offered but not yet written
#[test]
fn removing_the_task_behind_anothers_unsolicited_confirm_keeps_the_confirm() {
    for offered in [false, true] {
        let mut master = quiet();
        let (mut harness, [read, queued]) = anothers_confirm_staged_behind_a_read(&mut master);
        let before = if offered {
            harness.offer_unwritten()
        } else {
            let mut master = quiet();
            let (mut other, _) = anothers_confirm_staged_behind_a_read(&mut master);
            other.offer_unwritten()
        };
        harness.remove_association_without_running(OUTSTATION);

        assert_eq!(read.take(), Some(Err(removed())), "offered: {offered}");
        assert_eq!(harness.offer_unwritten(), before, "offered: {offered}");
        harness.run();
        harness.expect_write_to(OTHER, &unsol_confirm(Sequence::default()));
        // the harness's response timeout of 1 s from the removed read's request
        harness.expect_silence_for(Duration::from_millis(999));
        harness.advance(Duration::from_millis(1));
        harness.expect_write_to(OTHER, &class_0_request(Sequence::default()));
        assert_eq!(queued.take(), None, "offered: {offered}");
    }
}

// catches a removal that drops the removed association's unsolicited confirm and goes back to the
// read behind it without failing it: the read's response would complete it, and reach the
// association added at the address since. Staged, and offered but not yet written
#[test]
fn removing_an_association_fails_its_read_behind_its_own_unsolicited_confirm() {
    for offered in [false, true] {
        let mut master = create_association(AssociationConfig::quiet());
        let mut harness = master.begin();
        let read = harness.read(class_0());
        let read_seq = Sequence::default();
        harness.expect_write(&class_0_request(read_seq));
        harness.process_response_without_running(&unsol_null(Sequence::default(), false));
        if offered {
            harness.offer_unwritten();
        }
        let (mut read_events, mut assoc_events) =
            replaced(&mut harness, AssociationConfig::quiet());

        assert_eq!(read.take(), Some(Err(removed())), "offered: {offered}");
        harness.expect_nothing_sent();
        harness.process_response(&empty_response(read_seq));
        harness.expect_nothing_sent();
        assert_eq!(read_events.pop(), [], "offered: {offered}");
        assert_eq!(assoc_events.pop(), [], "offered: {offered}");
    }
}

// catches an end that leaves the poll whose read it interrupted due, which would read again the
// moment every session begins, or that leaves rescheduling it to the next session, which would wait
// out the outage and then a period: the poll runs one period after the master last saw the time,
// here when the read was written
#[test]
fn a_poll_interrupted_by_the_end_of_a_session_runs_one_period_after_the_master_last_saw_the_time() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let period = Duration::from_secs(10);
    harness.add_poll(class_0(), period);
    harness.advance(period);
    let Some(read) = harness.next_transmission() else {
        panic!("expected the poll's read");
    };
    assert_eq!(read.at, period);

    // no response by 10.5 s, within the response timeout, when the connection is lost
    harness.advance(Duration::from_millis(500));
    harness.end_session(EndReason::Disconnected);
    drop(harness);
    let mut harness = master.begin();
    harness.expect_silence_for(Duration::from_millis(9_499));
    harness.advance(Duration::from_millis(1));
    let Some(again) = harness.next_transmission() else {
        panic!("expected the poll's read again");
    };
    assert_eq!(again.at, Duration::from_secs(20));
}

/// A master with an association that runs no automatic tasks
fn quiet() -> TestMaster {
    create_association(AssociationConfig::quiet())
}

// The property below runs one master through several sessions with one to three associations,
// whose user requests, answers, silences, removals and re-adds it generates, and checks it against
// a model of each association's queue and the one request running. The claim: every request gets
// exactly one completion, with the result the model gives it, at the step that settles it.
// Requests of one association are written in the order they were made, each read with the
// association's next sequence and each link status check as a link status request, one at a time,
// when nothing else is running. A read completes on the empty response with its sequence from its
// outstation, a link status check on the link status reply from its outstation, and either fails
// with `ResponseTimeout` at its deadline; a fragment from the outstation a check waits on fails
// the check with `UnexpectedResponseHeaders`. A request to an association that is missing, or
// whose queue is full, fails at once with `NoSuchAssociation` or `TooManyRequests`. Removing an
// association fails its running and queued requests with `NoSuchAssociation` at once, and a
// request of it that was written keeps the master from starting another until its outstation
// answers it (a response with any sequence, or a link status reply) or its deadline passes. So a
// late answer never completes the request of an association added at that address since, which
// starts only after it. Ending the session for any reason, or dropping it, fails the running
// request and every association's queued ones with the reason's error, and the next session
// begins with nothing queued or waited for. After every step, and as each session begins, the
// master waits for the deadline the model has: the running request's, or the removed request's,
// which neither its removal, the removal of the association added since, nor another outstation's
// input moves.
//
// The model is keyed by slot, one address each: removing an association ends its generation, and
// a re-add starts another with an empty queue and its sequence from zero. The model is written
// from the rules above, not from the core, and builds its errors directly. It doesn't predict
// which association goes next when several have requests queued: the scheduler property covers
// that order, and `scheduling.rs` an association added again at a removed one's address. It takes
// what the master sent and checks it is the oldest request of an association with one.
// Completions are compared per step as sets, ordered by request; the order a session end fails
// them in is the example beside `ending_a_session_fails_its_requests_in_order_and_keeps_the_polls_for_the_next`
// in `master/session/tests.rs`.
//
// It catches a removal that fails the running or queued work of the association with another
// error, or never, or leaves the request it had written without a response window, so the next
// request goes out before the late answer; a window that ends on another outstation's answer or
// not on its own, or whose deadline moves; an answer credited to the wrong association or
// sequence; a session end that skips an association's queue, or the request running, or keeps a
// window; and a link status check that completes on another outstation's reply, or not at all.
//
// Its limits: 64 cases of 8 to 32 operations, over sessions that end by a drop or by each
// `EndReason`. Requests are class 0 reads and link status checks, every response is a single
// empty fragment, and the harness runs the core until it waits after every operation, so the
// removal of a staged or partly written transmission, unsolicited responses and their confirms,
// IIN bits and malformed fragments are left to the examples above. Response timeouts are 1, 2 and
// 1.5 s, the queues hold 3, 1 and 2 requests, and waits are 0.3 to 2.5 s. A quarter of the cases
// begin with a fixed history, in which the first association is replaced partway through its
// request's timeout, after input the master takes the time from, with a request of the new
// association queued: half after a read, half after a link status check, whose replacement is
// replaced in turn. Generated freely, windows whose deadline moves were caught in only some runs.

/// The outstation of a third association
const THIRD: EndpointAddress = EndpointAddress::raw(3072);

/// The outstation of the association in each slot
const ADDRESSES: [EndpointAddress; 3] = [OUTSTATION, OTHER, THIRD];

/// How long the association in each slot waits for a response; the harness gives the first 1 s
const TIMEOUTS: [Duration; 3] = [
    Duration::from_millis(1000),
    Duration::from_millis(2000),
    Duration::from_millis(1500),
];

/// How many requests the association in each slot queues
const CAPACITIES: [u16; 3] = [3, 1, 2];

/// The silences the cases wait through
const WAITS: [Duration; 4] = [
    Duration::from_millis(300),
    Duration::from_millis(700),
    Duration::from_millis(1000),
    Duration::from_millis(2500),
];

/// The configuration of the association in `slot`: quiet, with its response timeout and capacity
fn slot_config(slot: usize) -> AssociationConfig {
    AssociationConfig::quiet()
        .response_timeout(Period::saturating(TIMEOUTS[slot]))
        .max_queued_user_requests(NonZeroU16::new(CAPACITIES[slot]).unwrap())
}

/// What a case does, to the association, or the outstation, in a slot
#[derive(Clone, Debug)]
enum LifeOp {
    /// a user read of class 0
    Read(usize),
    /// a link status check
    CheckLink(usize),
    /// an empty response from the outstation, with the sequence of the last request the master
    /// sent it, from any association, or the sequence after that one
    Answer { slot: usize, wrong_seq: bool },
    /// a link status reply from the outstation
    LinkStatus(usize),
    /// silence for this long
    Wait(Duration),
    /// remove the association
    Remove(usize),
    /// add an association, refused if there is one
    Add(usize),
    /// remove the association and add another, with no poll in between
    Replace(usize),
    /// end the session for this reason, or drop it, and begin another; the error the session's
    /// unfinished work fails with
    End(Option<EndReason>, TaskErrorDetail),
}

/// A queued request, by the order it was made in, and whether it's a read or a link status check
#[derive(Copy, Clone, Debug)]
struct Request {
    id: usize,
    read: bool,
}

/// One generation of the association in a slot, from its add to its removal
#[derive(Default)]
struct Assoc {
    /// the sequence of its next read
    seq: Sequence,
    queue: VecDeque<Request>,
}

/// What the master is doing
#[derive(Copy, Clone, Debug)]
enum Phase {
    Idle,
    /// the request with `id` of the slot's association was written, and waits until `deadline`:
    /// a read with its sequence, or a link status check
    Running {
        slot: usize,
        id: usize,
        seq: Option<Sequence>,
        deadline: Duration,
    },
    /// a request of the slot's association, since removed, was written: nothing starts until its
    /// outstation answers or `deadline` passes
    Unanswered {
        slot: usize,
        deadline: Duration,
    },
}

/// A request and how it completed
type Completion = (usize, Result<(), TaskErrorDetail>);

struct LifecycleModel {
    assocs: [Option<Assoc>; 3],
    /// the sequence of the last read the master sent each slot's outstation, from any association
    last_sent: [Sequence; 3],
    phase: Phase,
    /// the time since the test clock started
    now: Duration,
    /// the completions since the last check
    expected: Vec<Completion>,
}

impl LifecycleModel {
    /// The first `count` slots have an association
    fn new(count: usize) -> Self {
        Self {
            assocs: core::array::from_fn(|slot| (slot < count).then(Assoc::default)),
            last_sent: [Sequence::default(); 3],
            phase: Phase::Idle,
            now: Duration::ZERO,
            expected: Vec::new(),
        }
    }

    fn complete(&mut self, id: usize, result: Result<(), TaskErrorDetail>) {
        self.expected.push((id, result));
    }

    /// A request of the association in `slot`: queued, or refused at once
    fn request(&mut self, slot: usize, request: Request) {
        let refused = match &mut self.assocs[slot] {
            None => Some(TaskErrorDetail::NoSuchAssociation(ADDRESSES[slot])),
            Some(assoc) if assoc.queue.len() >= usize::from(CAPACITIES[slot]) => {
                Some(TaskErrorDetail::TooManyRequests)
            }
            Some(assoc) => {
                assoc.queue.push_back(request);
                None
            }
        };
        if let Some(err) = refused {
            self.complete(request.id, Err(err));
        }
    }

    /// While idle with a request queued, the master starts one: the next thing `harness` saw it
    /// send must be the oldest request of an association with one
    fn start(&mut self, harness: &mut MasterHarness) -> Result<(), TestCaseError> {
        let queued = self.assocs.iter().flatten().any(|x| !x.queue.is_empty());
        if !matches!(self.phase, Phase::Idle) || !queued {
            return Ok(());
        }
        let sent = harness.next_transmission();
        let slot = sent
            .as_ref()
            .and_then(|sent| ADDRESSES.iter().position(|x| *x == sent.to));
        let started = slot.and_then(|slot| {
            let assoc = self.assocs[slot].as_mut()?;
            let request = assoc.queue.pop_front()?;
            let seq = request.read.then(|| assoc.seq.increment());
            Some((slot, request.id, seq))
        });
        let (Some(sent), Some((slot, id, seq))) = (sent, started) else {
            return Err(TestCaseError::fail(
                "the master didn't start a queued request".to_string(),
            ));
        };
        let expected = match seq {
            Some(seq) => Sent::Fragment(class_0_request(seq)),
            None => Sent::LinkStatusRequest,
        };
        prop_assert_eq!(
            sent,
            Transmission {
                to: ADDRESSES[slot],
                at: self.now,
                sent: expected,
            }
        );
        if let Some(seq) = seq {
            self.last_sent[slot] = seq;
        }
        self.phase = Phase::Running {
            slot,
            id,
            seq,
            deadline: self.now.saturating_add(TIMEOUTS[slot]),
        };
        Ok(())
    }

    /// An empty response with `seq` from the outstation in `slot`
    fn answer(&mut self, slot: usize, seq: Sequence) {
        self.phase = match self.phase {
            Phase::Running {
                slot: running,
                id,
                seq: Some(awaited),
                ..
            } if running == slot && awaited == seq => {
                self.complete(id, Ok(()));
                Phase::Idle
            }
            Phase::Running {
                slot: running,
                id,
                seq: None,
                ..
            } if running == slot => {
                self.complete(id, Err(TaskErrorDetail::UnexpectedResponseHeaders));
                Phase::Idle
            }
            Phase::Unanswered { slot: removed, .. } if removed == slot => Phase::Idle,
            phase => phase,
        };
    }

    /// A link status reply from the outstation in `slot`
    fn link_status(&mut self, slot: usize) {
        self.phase = match self.phase {
            Phase::Running {
                slot: running,
                id,
                seq: None,
                ..
            } if running == slot => {
                self.complete(id, Ok(()));
                Phase::Idle
            }
            Phase::Unanswered { slot: removed, .. } if removed == slot => Phase::Idle,
            phase => phase,
        };
    }

    /// Wait `duration`, through each deadline on the way and what the master starts there
    fn wait(
        &mut self,
        duration: Duration,
        harness: &mut MasterHarness,
    ) -> Result<(), TestCaseError> {
        let target = self.now.saturating_add(duration);
        while let Some(deadline) = self.deadline().filter(|at| *at <= target) {
            self.now = deadline;
            if let Phase::Running { id, .. } = self.phase {
                self.complete(id, Err(TaskErrorDetail::ResponseTimeout));
            }
            self.phase = Phase::Idle;
            self.start(harness)?;
        }
        self.now = target;
        Ok(())
    }

    /// When the master stops waiting for the response it waits for, if it waits for one
    fn deadline(&self) -> Option<Duration> {
        match self.phase {
            Phase::Idle => None,
            Phase::Running { deadline, .. } | Phase::Unanswered { deadline, .. } => Some(deadline),
        }
    }

    /// Remove the association in `slot`, if there is one
    fn remove(&mut self, slot: usize) {
        let Some(assoc) = self.assocs[slot].take() else {
            return;
        };
        let err = TaskErrorDetail::NoSuchAssociation(ADDRESSES[slot]);
        if let Phase::Running {
            slot: running,
            id,
            deadline,
            ..
        } = self.phase
        {
            if running == slot {
                self.complete(id, Err(err));
                self.phase = Phase::Unanswered { slot, deadline };
            }
        }
        for request in assoc.queue {
            self.complete(request.id, Err(err));
        }
    }

    /// Add an association in `slot`, returning whether there was none
    fn add(&mut self, slot: usize) -> bool {
        let added = self.assocs[slot].is_none();
        if added {
            self.assocs[slot] = Some(Assoc::default());
        }
        added
    }

    /// End the session: its unfinished work fails with `err`
    fn end(&mut self, err: TaskErrorDetail) {
        if let Phase::Running { id, .. } = self.phase {
            self.complete(id, Err(err));
        }
        self.phase = Phase::Idle;
        for assoc in self.assocs.iter_mut().flatten() {
            let queued = core::mem::take(&mut assoc.queue);
            let failed = queued.into_iter().map(|request| (request.id, Err(err)));
            self.expected.extend(failed);
        }
    }
}

/// Where each request's sink completes, its id the request's place in order
type Ledger = Vec<Slot<Result<(), TaskError>>>;

/// Check the requests completed since the last check against those `model` completed, and that
/// the master waits for the deadline the model has
fn check(
    harness: &MasterHarness,
    ledger: &Ledger,
    model: &mut LifecycleModel,
) -> Result<(), TestCaseError> {
    prop_assert_eq!(
        harness.deadline(),
        model.deadline().map(MonotonicTime::from_elapsed)
    );
    check_completions(ledger, model)
}

/// Check the requests completed since the last check against those `model` completed
fn check_completions(ledger: &Ledger, model: &mut LifecycleModel) -> Result<(), TestCaseError> {
    let told: Vec<_> = ledger
        .iter()
        .enumerate()
        .filter_map(|(id, done)| Some((id, done.take()?.map_err(|err| err.0))))
        .collect();
    let mut expected = core::mem::take(&mut model.expected);
    expected.sort_by_key(|(id, _)| *id);
    prop_assert_eq!(told, expected);
    Ok(())
}

/// Do `op`, which doesn't end the session, then check what the master sent and completed
fn lifecycle_step(
    harness: &mut MasterHarness,
    model: &mut LifecycleModel,
    ledger: &mut Ledger,
    op: &LifeOp,
) -> Result<(), TestCaseError> {
    match *op {
        LifeOp::Read(slot) => {
            ledger.push(harness.association(ADDRESSES[slot]).read(class_0()));
            let id = ledger.len().saturating_sub(1);
            model.request(slot, Request { id, read: true });
        }
        LifeOp::CheckLink(slot) => {
            ledger.push(harness.association(ADDRESSES[slot]).check_link_status());
            let id = ledger.len().saturating_sub(1);
            model.request(slot, Request { id, read: false });
        }
        LifeOp::Answer { slot, wrong_seq } => {
            let last = model.last_sent[slot];
            let seq = if wrong_seq {
                Sequence::new(last.next())
            } else {
                last
            };
            harness.process_response_from(ADDRESSES[slot], &empty_response(seq));
            model.answer(slot, seq);
        }
        LifeOp::LinkStatus(slot) => {
            harness.process_link_status_from(ADDRESSES[slot]);
            model.link_status(slot);
        }
        LifeOp::Wait(duration) => {
            harness.advance(duration);
            model.wait(duration, harness)?;
            prop_assert_eq!(harness.elapsed(), model.now);
        }
        LifeOp::Remove(slot) => {
            harness.remove_association(ADDRESSES[slot]);
            model.remove(slot);
        }
        LifeOp::Add(slot) => {
            let added = harness.add_association(ADDRESSES[slot], slot_config(slot), TestApp::new());
            prop_assert_eq!(added.is_ok(), model.add(slot));
        }
        LifeOp::Replace(slot) => {
            harness.replace_association(ADDRESSES[slot], slot_config(slot), TestApp::new());
            model.remove(slot);
            model.add(slot);
        }
        // the caller ends the session
        LifeOp::End(..) => {}
    }
    model.start(harness)?;
    prop_assert_eq!(harness.next_transmission(), None);
    check(harness, ledger, model)
}

/// Run `ops` on a master whose first `count` slots have an association, a session for each
/// [`LifeOp::End`] and one after the last, which is dropped
fn run_lifecycle_case(count: usize, ops: &[LifeOp]) -> Result<(), TestCaseError> {
    let mut master = create_association(slot_config(0));
    let mut model = LifecycleModel::new(count);
    let mut ledger = Ledger::new();
    let sessions = ops.split_inclusive(|op| matches!(op, LifeOp::End(..)));
    for (index, session) in sessions.enumerate() {
        let (steps, reason, err) = match session.split_last() {
            Some((LifeOp::End(reason, err), steps)) => (steps, *reason, *err),
            _ => (session, None, TaskErrorDetail::Shutdown),
        };
        let mut harness = master.begin();
        prop_assert_eq!(harness.next_transmission(), None);
        check(&harness, &ledger, &mut model)?;
        if index == 0 {
            for (slot, address) in ADDRESSES.iter().enumerate().take(count).skip(1) {
                let config = slot_config(slot);
                prop_assert_eq!(
                    harness.add_association(*address, config, TestApp::new()),
                    Ok(())
                );
            }
        }
        for op in steps {
            lifecycle_step(&mut harness, &mut model, &mut ledger, op)?;
        }
        if let Some(reason) = reason {
            harness.end_session(reason);
        }
        drop(harness);
        model.end(err);
        check_completions(&ledger, &mut model)?;
    }
    Ok(())
}

fn lifecycle_op() -> impl Strategy<Value = LifeOp> {
    let slot = || 0..ADDRESSES.len();
    prop_oneof![
        4 => slot().prop_map(LifeOp::Read),
        2 => slot().prop_map(LifeOp::CheckLink),
        3 => slot().prop_map(|slot| LifeOp::Answer { slot, wrong_seq: false }),
        1 => slot().prop_map(|slot| LifeOp::Answer { slot, wrong_seq: true }),
        2 => slot().prop_map(LifeOp::LinkStatus),
        3 => prop::sample::select(WAITS.to_vec()).prop_map(LifeOp::Wait),
        2 => slot().prop_map(LifeOp::Remove),
        2 => slot().prop_map(LifeOp::Add),
        1 => slot().prop_map(LifeOp::Replace),
        1 => prop::sample::select(session_ends()).prop_map(|(reason, err)| LifeOp::End(reason, err)),
    ]
}

/// A read of the first association written, the association replaced partway through its response
/// timeout, after a response it ignores, which the master takes as the time, and a read of the new
/// one queued behind the old read's response window
fn replaced_mid_read() -> Vec<LifeOp> {
    vec![
        LifeOp::Read(0),
        LifeOp::Wait(WAITS[0]),
        LifeOp::Answer {
            slot: 0,
            wrong_seq: true,
        },
        LifeOp::Replace(0),
        LifeOp::Read(0),
    ]
}

/// A link status check of the first association sent, the association replaced partway through
/// its response timeout, after another outstation's response, which the master takes as the time,
/// and a read of the new one queued behind the check's response window; then the new one replaced
/// in turn, and another read queued
fn replaced_mid_link_check() -> Vec<LifeOp> {
    vec![
        LifeOp::CheckLink(0),
        LifeOp::Wait(WAITS[0]),
        LifeOp::Answer {
            slot: 1,
            wrong_seq: false,
        },
        LifeOp::Replace(0),
        LifeOp::Read(0),
        LifeOp::Replace(0),
        LifeOp::Read(0),
    ]
}

/// 8 to 32 operations, an eighth of them after [`replaced_mid_read`] and an eighth after
/// [`replaced_mid_link_check`]
fn lifecycle_ops() -> impl Strategy<Value = Vec<LifeOp>> {
    let ops = |range| prop::collection::vec(lifecycle_op(), range);
    prop_oneof![
        6 => ops(8..=32),
        1 => ops(3..=27).prop_map(|ops| [replaced_mid_read(), ops].concat()),
        1 => ops(1..=25).prop_map(|ops| [replaced_mid_link_check(), ops].concat()),
    ]
}

proptest! {
    #![proptest_config(proptest_config(64))]

    #[test]
    fn sessions_of_several_associations_follow_the_lifecycle_model(
        count in 1..=3usize,
        ops in lifecycle_ops(),
    ) {
        run_lifecycle_case(count, &ops)?;
    }
}
