// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! How a session ends however the I/O loop ends it: a session begun after one that was abandoned,
//! whose task in progress alone failed, or that is still communicating, ends that one first; a
//! failed task in progress stops the master; and work that outlives its association never reaches
//! an association added at its address since

use core::time::Duration;

use crate::app::control::{Group12Var1, OpType};
use crate::app::{ControlField, Iin, Period, Sequence};
use crate::driver::PhysAddr;
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorDetail;
use crate::master::request::CommandSupport;
use crate::master::session::core_harness::{
    create_association, link_status_request_from, MasterHarness, TestMaster, Transmission,
};
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::*;
use crate::master::tests::harness::{AssocInfoEventQueue, ReadEventQueue, TestApp, OTHER};
use crate::master::tests::outcomes::OUTSTATION;
use crate::master::{CommandBuilder, CommandHeaders, CommandMode, TaskError};
use crate::util::end::EndReason;
use crate::util::test_support::{named_case, Sent};

// catches a removal that leaves the removed association's read waiting: the response to it would
// complete it successfully, and reach the application added at that address since, which never
// asked for it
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
    harness.process_response(&empty_response(read_seq));

    assert_eq!(
        read.take(),
        Some(Err(TaskErrorDetail::NoSuchAssociation(OUTSTATION).into()))
    );
    assert_eq!(read_events.pop(), []);
    assert_eq!(assoc_events.pop(), []);
    harness.expect_nothing_sent();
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
    let keep_alive = Period::saturating(Duration::from_secs(1));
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
