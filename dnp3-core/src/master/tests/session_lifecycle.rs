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
use crate::app::{Period, Sequence};
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorDetail;
use crate::master::request::CommandSupport;
use crate::master::session::core_harness::{
    create_association, started_association, MasterHarness, Transmission,
};
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::*;
use crate::master::tests::harness::{
    startup_events, AssocInfoEvent, AssocInfoEventQueue, ReadEventQueue, TestApp, OTHER,
};
use crate::master::tests::outcomes::OUTSTATION;
use crate::master::{CommandBuilder, CommandHeaders, CommandMode, TaskError, TaskType};
use crate::util::end::EndReason;
use crate::util::test_support::{named_case, Sent};

/// A master that finished the default startup, with a class 0 read in progress and another
/// queued behind it, and the sequence of the next request it sends
fn reading_with_one_queued() -> (MasterHarness, Sequence, [Slot<Result<(), TaskError>>; 2]) {
    let (mut harness, mut seq) = started_association(AssociationConfig::default());
    let active = harness.read(class_0());
    harness.expect_write(&class_0_request(seq.increment()));
    let queued = harness.read(class_0());
    harness.expect_nothing_sent();
    harness.assoc_events.pop();
    (harness, seq, [active, queued])
}

/// The startup the master runs again from `seq`, once each association starts over
fn expect_startup_again(harness: &mut MasterHarness, seq: &mut Sequence) {
    let first = seq.value();
    harness.startup_procedure(seq);
    harness.read_events.pop();
    assert_eq!(harness.assoc_events.pop(), startup_events(first));
}

// catches a session begun after an abandoned one that inherits it: the queued read would go out
// on the new connection, and the startup (DISABLE_UNSOLICITED, the integrity poll,
// ENABLE_UNSOLICITED) wouldn't run again for the outstation reached through it
#[test]
fn a_session_begun_after_an_abandoned_one_fails_its_queue_and_starts_over() {
    let (mut harness, mut seq, [active, queued]) = reading_with_one_queued();
    harness.abandon();
    // the read in progress is reported to no one
    assert_eq!(active.take(), None);
    assert_eq!(queued.take(), None);

    harness.begin_session();
    assert_eq!(
        queued.take(),
        Some(Err(TaskErrorDetail::NoConnection.into()))
    );
    expect_startup_again(&mut harness, &mut seq);
    assert_eq!(active.take(), None);
}

// catches a second begin that drops the session it finds without ending it: the read in progress
// would never be completed, and the queued read would go out on the new connection
#[test]
fn a_session_begun_while_one_communicates_ends_that_one_first() {
    let (mut harness, mut seq, [active, queued]) = reading_with_one_queued();
    harness.begin_session();
    let failed = Some(Err(TaskErrorDetail::NoConnection.into()));
    assert_eq!(active.take(), failed);
    assert_eq!(queued.take(), failed);
    let first = seq.value();
    harness.startup_procedure(&mut seq);
    harness.read_events.pop();
    let failure =
        AssocInfoEvent::TaskFailure(TaskType::UserRead, TaskErrorDetail::NoConnection.into());
    assert_eq!(
        harness.assoc_events.pop(),
        [vec![failure], startup_events(first)].concat()
    );
}

// catches a failed task in progress that leaves the master communicating: the next poll would
// start the queued read on the connection that just failed
#[test]
fn a_failed_task_in_progress_stops_the_master_until_the_session_ends() {
    let (mut harness, _, [active, queued]) = reading_with_one_queued();
    harness.fail_active(EndReason::Disconnected);
    assert_eq!(
        active.take(),
        Some(Err(TaskErrorDetail::NoConnection.into()))
    );
    harness.assoc_events.pop();
    harness.expect_nothing_sent();
    assert_eq!(queued.take(), None);

    harness.end_session(EndReason::Shutdown);
    assert_eq!(queued.take(), Some(Err(TaskErrorDetail::Shutdown.into())));
}

// catches a removal that leaves the removed association's read waiting: the response to it would
// complete it successfully, and reach the application added at that address since, which never
// asked for it
#[test]
fn a_response_for_a_removed_association_never_reaches_one_added_at_its_address() {
    let (mut harness, mut seq) = started_association(AssociationConfig::default());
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
    let (mut harness, _) = started_association(AssociationConfig::default());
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
    let (mut harness, _) = started_association(AssociationConfig::default());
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
    let (mut harness, mut seq) = started_association(AssociationConfig::default());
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
    let (mut harness, _) = started_association(AssociationConfig::default());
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
    let (mut harness, _) = started_association(AssociationConfig::default());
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
    let (mut harness, _) = started_association(AssociationConfig::default());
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
    let (mut harness, mut seq) = started_association(AssociationConfig::default());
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

// catches a removal that keeps a task's confirm staged for the removed association: the confirm of
// its response would still go out
#[test]
fn an_unwritten_confirm_of_a_removed_associations_response_is_never_written() {
    let (mut harness, mut seq) = started_association(AssociationConfig::default());
    let read = harness.read(class_0());
    let read_seq = seq.increment();
    harness.expect_write(&class_0_request(read_seq));
    harness.assoc_events.pop();
    // FIR, FIN and CON: the response asks to be confirmed
    harness.process_response_without_running(&[0xE0 | read_seq.value(), 0x81, 0x00, 0x00]);
    replaced(&mut harness, AssociationConfig::quiet());

    harness.expect_nothing_sent();
    let removed = TaskErrorDetail::NoSuchAssociation(OUTSTATION);
    assert_eq!(read.take(), Some(Err(removed.into())));
}

// catches a removal that leaves the task in progress as it was, rather than failing it before the
// removal returns: a read and a link status check would fail only when their answer came, or
// their deadline passed, and any of them, a staged request too, no sooner than the next poll
#[test]
fn removing_an_association_fails_its_task_in_progress_at_once() {
    named_case("waiting read", || {
        let (mut harness, mut seq) = started_association(AssociationConfig::default());
        let read = harness.read(class_0());
        harness.expect_write(&class_0_request(seq.increment()));
        harness.remove_association_without_running(OUTSTATION);
        assert_eq!(read.take(), Some(Err(removed())));
    });
    named_case("staged request", || {
        let (mut harness, _) = started_association(AssociationConfig::default());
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
        let (mut harness, _) = started_association(AssociationConfig::default());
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
    let mut harness = create_association(AssociationConfig::quiet());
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
    let mut harness = with_other();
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
    let mut harness = with_other();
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
        let mut harness = with_other();
        let _check = harness.check_link_status();
        harness.expect_link_status_request();
        let _other = harness.association(OTHER).read(class_0());
        harness.remove_association(OUTSTATION);
        harness.process_link_status_from(OUTSTATION);
        harness.expect_write_to(OTHER, &class_0_request(Sequence::default()));
    });
    named_case("malformed fragment", || {
        let mut harness = with_other();
        let _read = harness.read(class_0());
        harness.expect_write(&class_0_request(Sequence::default()));
        let _other = harness.association(OTHER).read(class_0());
        harness.remove_association(OUTSTATION);
        // a response cut short before its IIN
        harness.process_response(&[0xC0, 0x81]);
        harness.expect_write_to(OTHER, &class_0_request(Sequence::default()));
    });
}

/// A master with a quiet association, and a second at [`OTHER`]
fn with_other() -> MasterHarness {
    let mut harness = create_association(AssociationConfig::quiet());
    harness
        .add_association(OTHER, AssociationConfig::quiet(), TestApp::new())
        .unwrap();
    harness
}

/// A master whose read of its association waits, with a read of [`OTHER`] queued behind it, and
/// an unsolicited response from [`OTHER`] handled, whose confirm is staged. Returns the reads
fn anothers_confirm_staged_behind_a_read() -> (MasterHarness, [Slot<Result<(), TaskError>>; 2]) {
    let mut harness = with_other();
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
        let (mut harness, [read, queued]) = anothers_confirm_staged_behind_a_read();
        let before = if offered {
            harness.offer_unwritten()
        } else {
            anothers_confirm_staged_behind_a_read().0.offer_unwritten()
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
        let mut harness = create_association(AssociationConfig::quiet());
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

// catches a failed task in progress that the master fails at the time it last entered instead of
// the time it's given: a periodic poll whose read the failure ends would run again one period
// after that earlier time
#[test]
fn a_poll_failed_in_progress_runs_again_one_period_after_it_failed() {
    let mut harness = create_association(AssociationConfig::quiet());
    let period = Duration::from_secs(10);
    harness.add_poll(class_0(), period);
    harness.advance(period);
    let Some(read) = harness.next_transmission() else {
        panic!("expected the poll's read");
    };
    assert_eq!(read.at, period);

    // no response by 10.5 s, within the response timeout, when the connection is lost
    harness.advance(Duration::from_millis(500));
    harness.fail_active(EndReason::Disconnected);
    harness.end_session(EndReason::Disconnected);
    harness.begin_session();
    harness.expect_silence_for(Duration::from_millis(9_999));
    harness.advance(Duration::from_millis(1));
    let Some(again) = harness.next_transmission() else {
        panic!("expected the poll's read again");
    };
    assert_eq!(again.at, Duration::from_millis(20_500));
}

/// The removal tests that need a per-thread tracing subscriber, which needs std
#[cfg(feature = "std")]
mod spans {
    use std::sync::atomic::{AtomicU64, Ordering};

    use tracing::callsite::rebuild_interest_cache;
    use tracing::span::{Attributes, Id, Record};
    use tracing::subscriber::with_default;
    use tracing::{Event, Metadata, Subscriber};

    use super::with_other;
    use crate::app::Sequence;
    use crate::master::session::core_harness::MasterHarness;
    use crate::master::tests::harness::requests::{
        class_0, class_0_request, unsol_confirm, unsol_null,
    };
    use crate::master::tests::harness::OTHER;
    use crate::master::tests::outcomes::OUTSTATION;

    /// A subscriber that enables every span and records nothing, so a task's span has an id
    #[derive(Default)]
    struct EverySpan(AtomicU64);

    impl Subscriber for EverySpan {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _: &Attributes<'_>) -> Id {
            // ids start at 1
            Id::from_u64(self.0.fetch_add(1, Ordering::Relaxed).saturating_add(1))
        }

        fn record(&self, _: &Id, _: &Record<'_>) {}

        fn record_follows_from(&self, _: &Id, _: &Id) {}

        fn event(&self, _: &Event<'_>) {}

        fn enter(&self, _: &Id) {}

        fn exit(&self, _: &Id) {}
    }

    /// A master with an association and another at [`OTHER`], whose read waits for its response
    /// in a span with an id. A test on another thread that makes the span's callsite while this
    /// thread's subscriber is set leaves the callsite disabled until its interest is rebuilt
    fn reading_in_a_span() -> MasterHarness {
        (0..10)
            .find_map(|_| {
                rebuild_interest_cache();
                let mut harness = with_other();
                // the read is failed by the removal, so its outcome is checked elsewhere
                drop(harness.read(class_0()));
                harness.expect_write(&class_0_request(Sequence::default()));
                harness.task_span().id().is_some().then_some(harness)
            })
            .expect("the read's span has an id")
    }

    // catches a removal that leaves what it keeps without a task in the failed task's span: input
    // from other outstations, and the confirms it needs, would be logged under the removed task
    // until its response window ended. A read waiting for its response, and one behind another
    // association's unsolicited confirm
    #[test]
    fn removing_an_association_drops_its_failed_tasks_span() {
        for behind_confirm in [false, true] {
            with_default(EverySpan::default(), || {
                let mut harness = reading_in_a_span();
                let unsolicited = Sequence::default();
                if behind_confirm {
                    harness.process_response_from_without_running(
                        OTHER,
                        &unsol_null(unsolicited, false),
                    );
                }
                harness.remove_association_without_running(OUTSTATION);

                assert_eq!(
                    harness.task_span().id(),
                    None,
                    "behind a confirm: {behind_confirm}"
                );
                if behind_confirm {
                    harness.run();
                    harness.expect_write_to(OTHER, &unsol_confirm(unsolicited));
                }
            });
        }
    }
}
