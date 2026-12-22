// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Time syncs, automatic and requested: the requests of each procedure, how they fail, when the
//! automatic one retries, and what it holds up

use crate::app::EventClasses;
use crate::master::tests::harness::TestApp;
use crate::master::tests::outcomes::OUTSTATION;
use crate::master::ReadRequest;
use crate::master::TaskType;
use crate::master::TimeSyncProcedure;
use crate::util::test_support::named_case;
use alloc::sync::Arc;
use core::time::Duration;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::harness::requests::*;
use super::harness::{AssocInfoEvent, TestTime};
use crate::app::{FunctionCode, Iin, Iin1, Iin2, ObjectParseError, Sequence, Timestamp};
use crate::master::association::AssociationConfig;
use crate::master::error::{TaskErrorDetail, TimeSyncErrorDetail};
use crate::master::session::core_harness::{
    create_association_with_time, MasterHarness, TestMaster,
};

pub(super) const NEED_TIME: Iin = Iin::new(Iin1::new(0x10), Iin2::new(0x00));

const SECOND: Duration = Duration::from_secs(1);

/// Long enough for any retry the tests don't expect to have been sent
const QUIET: Duration = Duration::from_secs(60);

fn config(auto_time_sync: Option<TimeSyncProcedure>) -> AssociationConfig {
    AssociationConfig {
        auto_time_sync,
        ..AssociationConfig::quiet()
    }
}

/// A master whose association runs no other tasks, with the fixed system time
fn harness(auto_time_sync: Option<TimeSyncProcedure>) -> TestMaster {
    create_association_with_time(config(auto_time_sync), TestTime::Fixed)
}

/// A master whose association runs no other tasks, and never has the system time, counting how
/// often it's asked for it
fn harness_without_time(
    auto_time_sync: Option<TimeSyncProcedure>,
) -> (TestMaster, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let time = TestTime::None(count.clone());
    (
        create_association_with_time(config(auto_time_sync), time),
        count,
    )
}

/// An empty response with sequence `seq` that carries `objects`
fn response_with(seq: Sequence, objects: &[u8]) -> Vec<u8> {
    let mut response = empty_response(seq);
    response.extend_from_slice(objects);
    response
}

/// Report NEED_TIME in an unsolicited null response
fn report_need_time(harness: &mut MasterHarness, unsol_seq: Sequence) {
    harness.respond_and_expect(
        &unsol_null_custom_iin(unsol_seq, NEED_TIME),
        &unsol_confirm(unsol_seq),
    );
}

/// Answer the request a time sync with `procedure` sends before its WRITE, if it sends one, with
/// sequence `seq` and no delay, returning the function the time sync starts with and the WRITE it
/// sends next
fn start_time_sync(
    harness: &mut MasterHarness,
    procedure: TimeSyncProcedure,
    seq: &mut Sequence,
) -> (FunctionCode, Vec<u8>) {
    match procedure {
        TimeSyncProcedure::Lan => {
            harness.expect_write_and_respond(
                &record_current_time(*seq),
                &empty_response(seq.increment()),
            );
            (
                FunctionCode::RecordCurrentTime,
                write_last_recorded_time(*seq),
            )
        }
        TimeSyncProcedure::NonLan => {
            // no time passes between the request and the response
            harness.expect_write_and_respond(
                &delay_measure(*seq),
                &delay_measure_response(seq.increment(), 0),
            );
            (FunctionCode::DelayMeasure, write_absolute_time(*seq))
        }
        TimeSyncProcedure::DirectWriteAbsTime => (FunctionCode::Write, write_absolute_time(*seq)),
    }
}

/// Answer every request of a time sync with `procedure` that succeeds, starting with sequence
/// `seq`, expecting each request as soon as the one before is answered; returns the function the
/// time sync starts with
fn complete_time_sync(
    harness: &mut MasterHarness,
    procedure: TimeSyncProcedure,
    seq: &mut Sequence,
) -> FunctionCode {
    let (first, write) = start_time_sync(harness, procedure, seq);
    harness.expect_write_and_respond(&write, &empty_response(seq.increment()));
    first
}

/// The procedures that send a request before their WRITE
const TWO_STEP: [TimeSyncProcedure; 2] = [TimeSyncProcedure::Lan, TimeSyncProcedure::NonLan];

// catches an automatic time sync that doesn't start at once when the outstation reports NEED_TIME,
// sends the wrong requests for its procedure, or runs again once it succeeded
#[test]
fn auto_time_sync_completes_and_is_not_repeated() {
    for procedure in TWO_STEP {
        named_case(format!("{procedure:?}"), || {
            let mut master = harness(Some(procedure));
            let mut harness = master.begin();
            let mut seq = Sequence::default();

            report_need_time(&mut harness, Sequence::default());
            let first = complete_time_sync(&mut harness, procedure, &mut seq);

            assert_eq!(
                harness.assoc_events.pop(),
                [
                    AssocInfoEvent::Unsolicited(false, Sequence::new(0)),
                    AssocInfoEvent::TaskStart(TaskType::TimeSync, first, Sequence::new(0)),
                    AssocInfoEvent::TaskSuccess(TaskType::TimeSync, first, Sequence::new(1)),
                ]
            );
            harness.expect_silence_for(QUIET);
        });
    }
}

// catches an automatic time sync that gives up while the outstation still needs the time, or
// retries before or after its 1 s backoff, and its failure reported to the application as a bad
// response
#[test]
fn auto_time_sync_retries_after_the_backoff_when_the_outstation_still_needs_time() {
    let mut master = harness(Some(TimeSyncProcedure::Lan));
    let mut harness = master.begin();
    let mut seq = Sequence::default();

    report_need_time(&mut harness, Sequence::default());
    harness.expect_write_and_respond(&record_current_time(seq), &empty_response(seq.increment()));
    harness.expect_write_and_respond(
        &write_last_recorded_time(seq),
        &empty_response_custom_iin(seq.increment(), NEED_TIME),
    );
    let failed =
        AssocInfoEvent::TaskFailure(TaskType::TimeSync, TaskErrorDetail::OperationFailed.into());
    assert_eq!(harness.assoc_events.pop().last(), Some(&failed));

    harness.advance(SECOND);
    harness.expect_write(&record_current_time(seq));
    harness.process_response(&empty_response(seq.increment()));
    harness.expect_write_and_respond(
        &write_last_recorded_time(seq),
        &empty_response(seq.increment()),
    );

    harness.expect_silence_for(QUIET);
}

// catches an automatic time sync without the system time that sends a request, isn't reported as
// a failed task, stops retrying, or retries with a backoff that doesn't double from 1 s
#[test]
fn auto_time_sync_without_system_time_reports_failure_and_retries_with_a_growing_backoff() {
    let (mut master, count) = harness_without_time(Some(TimeSyncProcedure::Lan));
    let mut harness = master.begin();
    let attempt = [
        AssocInfoEvent::TaskStart(
            TaskType::TimeSync,
            FunctionCode::RecordCurrentTime,
            Sequence::new(0),
        ),
        AssocInfoEvent::TaskFailure(
            TaskType::TimeSync,
            TaskErrorDetail::SystemTimeNotAvailable.into(),
        ),
    ];

    report_need_time(&mut harness, Sequence::default());
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let mut events = vec![AssocInfoEvent::Unsolicited(false, Sequence::new(0))];
    events.extend(attempt);
    assert_eq!(harness.assoc_events.pop(), events);

    for (at, attempts) in [(1, 2), (3, 3), (7, 4)] {
        harness.advance_to_next_deadline();
        assert_eq!(harness.elapsed(), Duration::from_secs(at));
        assert_eq!(count.load(Ordering::SeqCst), attempts, "at {at} s");
        assert_eq!(harness.assoc_events.pop(), attempt, "at {at} s");
    }
    harness.expect_nothing_sent();

    // no attempt between the 7 s one and the next backoff
    harness.advance(Duration::from_millis(500));
    assert_eq!(count.load(Ordering::SeqCst), 4);
    assert_eq!(harness.assoc_events.pop(), []);
    harness.expect_nothing_sent();
}

// catches a requested time sync that sends the wrong requests for its procedure, or whose
// requester isn't told it succeeded
#[test]
fn user_time_sync_completes_the_request() {
    for procedure in TWO_STEP {
        named_case(format!("{procedure:?}"), || {
            let mut master = harness(None);
            let mut harness = master.begin();
            let mut seq = Sequence::default();

            let sync = harness.synchronize_time(procedure);
            complete_time_sync(&mut harness, procedure, &mut seq);

            assert_eq!(sync.take(), Some(Ok(())));
            harness.expect_silence_for(QUIET);
        });
    }
}

/// Objects of delay measure responses that don't hold exactly one g52v2
const BAD_DELAYS: [&[u8]; 5] = [
    // g52v1 (coarse, in seconds) with a count of one
    &[52, 1, 0x07, 1, 0x00, 0x00],
    // g52v2 with a count of zero
    &[52, 2, 0x07, 0],
    // g52v2 with a count of two
    &[52, 2, 0x07, 2, 0x00, 0x00, 0x00, 0x00],
    // two g52v2 headers, each with a count of one
    &[52, 2, 0x07, 1, 0x00, 0x00, 52, 2, 0x07, 1, 0x00, 0x00],
    // a CTO instead of a time delay
    &[51, 1, 0x07, 1, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
];

// catches a non-LAN time sync that takes a delay from a response without exactly one fine time
// delay, or writes the time after one
#[test]
fn non_lan_time_sync_fails_without_a_write_if_the_delay_is_not_one_g52v2() {
    let mut master = harness(None);
    let mut harness = master.begin();
    let mut seq = Sequence::default();

    for objects in BAD_DELAYS {
        let sync = harness.synchronize_time(TimeSyncProcedure::NonLan);
        // the delay measure is the next write, so nothing followed the last failure
        harness.expect_write_and_respond(
            &delay_measure(seq),
            &response_with(seq.increment(), objects),
        );
        assert_eq!(
            sync.take(),
            Some(Err(TaskErrorDetail::UnexpectedResponseHeaders.into())),
            "{objects:?}"
        );
    }

    // a valid delay measure is answered with a WRITE
    let sync = harness.synchronize_time(TimeSyncProcedure::NonLan);
    complete_time_sync(&mut harness, TimeSyncProcedure::NonLan, &mut seq);
    assert_eq!(sync.take(), Some(Ok(())));
}

// catches a non-LAN time sync whose system time plus the propagation delay is past the largest
// 48-bit time writing a wrapped, saturated or unadjusted time instead of failing, and the failure
// reported to the application as a bad response
#[test]
fn non_lan_time_sync_fails_without_a_write_when_the_time_to_write_overflows() {
    let time = TestTime::At(Timestamp::max());
    let mut master = create_association_with_time(config(None), time);
    let mut harness = master.begin();
    let seq = Sequence::default();

    let sync = harness.synchronize_time(TimeSyncProcedure::NonLan);
    harness.expect_write(&delay_measure(seq));
    // a 2 ms round trip with no outstation delay: a propagation delay of 1 ms
    harness.advance(Duration::from_millis(2));
    harness.process_response(&delay_measure_response(seq, 0));

    assert_eq!(sync.take(), Some(Err(TimeSyncErrorDetail::Overflow.into())));
    // the outstation answered, so the application sees an operation that failed
    assert_eq!(
        harness.assoc_events.pop(),
        [
            AssocInfoEvent::TaskStart(TaskType::TimeSync, FunctionCode::DelayMeasure, seq),
            AssocInfoEvent::TaskFailure(
                TaskType::TimeSync,
                TaskErrorDetail::OperationFailed.into()
            ),
        ]
    );
    harness.expect_silence_for(QUIET);
}

// catches a requested time sync whose timeout isn't reported to its requester, or that the
// automatic time sync retries though the outstation never asked for the time
#[test]
fn user_time_sync_timeout_is_reported_to_the_caller_and_not_retried() {
    let mut master = harness(Some(TimeSyncProcedure::Lan));
    let mut harness = master.begin();

    let sync = harness.synchronize_time(TimeSyncProcedure::Lan);
    harness.expect_write(&record_current_time(Sequence::default()));
    assert_eq!(sync.take(), None);

    harness.advance(SECOND);
    assert_eq!(
        sync.take(),
        Some(Err(TaskErrorDetail::ResponseTimeout.into()))
    );
    harness.expect_silence_for(QUIET);
}

// catches a requested time sync without the system time that sends a request, isn't reported to
// its requester, or schedules a retry
#[test]
fn user_time_sync_without_system_time_fails_without_scheduling_a_retry() {
    let (mut master, count) = harness_without_time(Some(TimeSyncProcedure::Lan));
    let mut harness = master.begin();

    let sync = harness.synchronize_time(TimeSyncProcedure::Lan);
    assert_eq!(
        sync.take(),
        Some(Err(TaskErrorDetail::SystemTimeNotAvailable.into()))
    );

    harness.expect_silence_for(QUIET);
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

// catches a requested time sync reported as a success though the outstation still needs the time,
// and a NEED_TIME in its response that doesn't start the automatic time sync at once
#[test]
fn user_time_sync_that_still_needs_time_fails_and_starts_the_auto_time_sync() {
    let mut master = harness(Some(TimeSyncProcedure::Lan));
    let mut harness = master.begin();
    let mut seq = Sequence::default();

    let sync = harness.synchronize_time(TimeSyncProcedure::Lan);
    harness.expect_write_and_respond(&record_current_time(seq), &empty_response(seq.increment()));
    harness.expect_write_and_respond(
        &write_last_recorded_time(seq),
        &empty_response_custom_iin(seq.increment(), NEED_TIME),
    );
    assert_eq!(
        sync.take(),
        Some(Err(TimeSyncErrorDetail::StillNeedsTime.into()))
    );

    complete_time_sync(&mut harness, TimeSyncProcedure::Lan, &mut seq);

    assert_eq!(
        harness.assoc_events.pop(),
        [
            AssocInfoEvent::TaskStart(
                TaskType::TimeSync,
                FunctionCode::RecordCurrentTime,
                Sequence::new(0)
            ),
            AssocInfoEvent::TaskFailure(
                TaskType::TimeSync,
                TaskErrorDetail::OperationFailed.into()
            ),
            AssocInfoEvent::TaskStart(
                TaskType::TimeSync,
                FunctionCode::RecordCurrentTime,
                Sequence::new(2)
            ),
            AssocInfoEvent::TaskSuccess(
                TaskType::TimeSync,
                FunctionCode::RecordCurrentTime,
                Sequence::new(3)
            ),
        ]
    );
    harness.expect_silence_for(QUIET);
}

// catches a delay measure response that doesn't parse reported as anything but its parse error,
// or followed by a WRITE or a retry
#[test]
fn user_non_lan_time_sync_fails_with_the_cause_when_the_delay_measure_response_does_not_parse() {
    let cases: [(&[u8], ObjectParseError); 2] = [
        // g52v2 cut short after its qualifier
        (&[52, 2, 0x07], ObjectParseError::InsufficientBytes),
        // a variation of g52 that doesn't exist
        (
            &[52, 9, 0x07, 1, 0x00, 0x00],
            ObjectParseError::UnknownGroupVariation(52, 9),
        ),
    ];
    for (objects, cause) in cases {
        named_case(format!("{objects:?}"), || {
            let mut master = harness(None);
            let mut harness = master.begin();
            let seq = Sequence::default();

            let sync = harness.synchronize_time(TimeSyncProcedure::NonLan);
            harness.expect_write_and_respond(&delay_measure(seq), &response_with(seq, objects));

            let err: TaskErrorDetail = cause.into();
            assert_eq!(sync.take(), Some(Err(err.into())));
            harness.expect_silence_for(QUIET);
            assert_eq!(
                harness.assoc_events.pop(),
                [
                    AssocInfoEvent::TaskStart(TaskType::TimeSync, FunctionCode::DelayMeasure, seq),
                    AssocInfoEvent::TaskFailure(TaskType::TimeSync, err.into()),
                ]
            );
        });
    }
}

// catches a WRITE response with objects taken for a success, objects that parse reported as
// malformed, or objects that don't parse reported without their cause, for every procedure
#[test]
fn user_time_sync_fails_when_the_write_response_has_objects() {
    let cases: [(&[u8], TaskErrorDetail); 3] = [
        // a g52v2 time delay
        (
            &[52, 2, 0x07, 1, 0x00, 0x00],
            TaskErrorDetail::UnexpectedResponseHeaders,
        ),
        // a header cut short after its group
        (&[0x01], ObjectParseError::InsufficientBytes.into()),
        // a variation of g50 that doesn't exist
        (
            &[50, 9, 0x07, 1],
            ObjectParseError::UnknownGroupVariation(50, 9).into(),
        ),
    ];
    let procedures = [
        TimeSyncProcedure::Lan,
        TimeSyncProcedure::NonLan,
        TimeSyncProcedure::DirectWriteAbsTime,
    ];
    for procedure in procedures {
        for (objects, err) in cases {
            named_case(format!("{procedure:?} {objects:?}"), || {
                let mut master = harness(None);
                let mut harness = master.begin();
                let mut seq = Sequence::default();

                let sync = harness.synchronize_time(procedure);
                let (first, write) = start_time_sync(&mut harness, procedure, &mut seq);
                harness.expect_write_and_respond(&write, &response_with(seq, objects));

                assert_eq!(sync.take(), Some(Err(err.into())));
                harness.expect_silence_for(QUIET);
                assert_eq!(
                    harness.assoc_events.pop(),
                    [
                        AssocInfoEvent::TaskStart(TaskType::TimeSync, first, Sequence::new(0)),
                        AssocInfoEvent::TaskFailure(TaskType::TimeSync, err.into()),
                    ]
                );
            });
        }
    }
}

/// When the default configuration's first keep-alive is due, if the master sent nothing after the
/// start
const KEEP_ALIVE: Duration = Duration::from_secs(60);

const DEVICE_RESTART_AND_NEED_TIME: Iin = Iin::new(Iin1::new(0x90), Iin2::new(0x00));

/// The default startup procedure with the automatic LAN time sync
fn startup_harness() -> TestMaster {
    let config = AssociationConfig {
        auto_time_sync: Some(TimeSyncProcedure::Lan),
        ..AssociationConfig::default()
    };
    create_association_with_time(config, TestTime::Fixed)
}

/// Answer the LAN time sync the outstation asked for, then the integrity scan and
/// ENABLE_UNSOLICITED, expecting each request as soon as the one before is answered, then nothing
/// until the keep-alive
fn sync_time_then_finish_startup(harness: &mut MasterHarness, seq: &mut Sequence) {
    complete_time_sync(harness, TimeSyncProcedure::Lan, seq);
    harness.expect_write_and_respond(
        &integrity_poll_request(*seq),
        &empty_response(seq.increment()),
    );
    harness.expect_write_and_respond(
        &enable_unsol_request(*seq),
        &empty_response(seq.increment()),
    );

    harness.advance(KEEP_ALIVE);
    harness.expect_link_status_request();
}

// catches a startup that runs the integrity scan before the time sync the outstation asked for
#[test]
fn auto_time_sync_runs_before_the_integrity_scan_at_startup() {
    let mut master = startup_harness();
    let mut harness = master.begin();
    let mut seq = Sequence::default();

    // the outstation needs the time
    harness.expect_write_and_respond(
        &disable_unsol_request(seq),
        &empty_response_custom_iin(seq.increment(), NEED_TIME),
    );
    sync_time_then_finish_startup(&mut harness, &mut seq);
}

// catches a restart that runs the integrity scan before the time sync the outstation asked for
#[test]
fn auto_time_sync_runs_before_the_integrity_scan_after_a_restart() {
    let mut master = startup_harness();
    let mut harness = master.begin();
    let mut seq = Sequence::default();
    harness.startup_procedure(&mut seq);

    // the outstation restarts and needs the time
    harness.respond_and_expect(
        &unsol_null_custom_iin(Sequence::default(), DEVICE_RESTART_AND_NEED_TIME),
        &unsol_confirm(Sequence::default()),
    );
    harness.expect_write_and_respond(&clear_restart_iin(seq), &empty_response(seq.increment()));
    sync_time_then_finish_startup(&mut harness, &mut seq);
}

const CLASS_1_EVENTS: Iin = Iin::new(Iin1::new(0x02), Iin2::new(0x00));

/// The default startup procedure with the automatic LAN time sync and event scans, and an
/// application that tells the time as `time` says
fn busy_harness(time: TestTime) -> TestMaster {
    let config = AssociationConfig {
        auto_time_sync: Some(TimeSyncProcedure::Lan),
        event_scan_on_events_available: EventClasses::all(),
        ..AssociationConfig::default()
    };
    create_association_with_time(config, time)
}

/// Add a poll of class 3 events
fn add_class_3_poll(harness: &mut MasterHarness, period: Duration) {
    harness.add_poll(ReadRequest::new().add_classes(class(3)), period);
}

/// Expect the startup integrity scan now, then answer it, ENABLE_UNSOLICITED, and the event scan
/// that the response to ENABLE_UNSOLICITED asks for, expecting each request as soon as the one
/// before is answered
fn finish_startup(harness: &mut MasterHarness, seq: &mut Sequence) {
    harness.expect_write_and_respond(
        &integrity_poll_request(*seq),
        &empty_response(seq.increment()),
    );
    harness.expect_write_and_respond(
        &enable_unsol_request(*seq),
        &empty_response_custom_iin(seq.increment(), CLASS_1_EVENTS),
    );
    harness.expect_write_and_respond(
        &class_scan_request(class(1), *seq),
        &empty_response(seq.increment()),
    );
}

// catches a time sync that fails to start and holds up the rest of the startup, or a poll, until
// it succeeds
#[test]
fn auto_time_sync_without_system_time_does_not_hold_up_the_association() {
    let count = Arc::new(AtomicUsize::new(0));
    let mut master = busy_harness(TestTime::None(count.clone()));
    let mut harness = master.begin();
    let mut seq = Sequence::default();
    add_class_3_poll(&mut harness, Duration::from_secs(5));

    // the outstation needs the time, but the master doesn't have it
    harness.expect_write_and_respond(
        &disable_unsol_request(seq),
        &empty_response_custom_iin(seq.increment(), NEED_TIME),
    );

    // the time sync fails without a request, and the rest of the startup goes ahead of its retry
    finish_startup(&mut harness, &mut seq);
    assert_eq!(count.load(Ordering::SeqCst), 1);

    // the poll runs on its schedule, while the time sync retries on its own after 1 and 2 s
    harness.advance(Duration::from_secs(5));
    harness.expect_write(&class_scan_request(class(3), seq));
    harness.process_response(&empty_response(seq.increment()));
    assert_eq!(count.load(Ordering::SeqCst), 3);
}

// catches a time sync that times out and holds up the rest of the startup, or a poll, until it
// succeeds
#[test]
fn auto_time_sync_that_times_out_does_not_hold_up_the_association() {
    let mut master = busy_harness(TestTime::Fixed);
    let mut harness = master.begin();
    let mut seq = Sequence::default();
    add_class_3_poll(&mut harness, Duration::from_secs(4));

    // the outstation needs the time, but never answers the time sync
    harness.expect_write_and_respond(
        &disable_unsol_request(seq),
        &empty_response_custom_iin(seq.increment(), NEED_TIME),
    );
    harness.expect_write(&record_current_time(seq));
    seq.increment();

    // the rest of the startup goes as soon as the time sync times out, ahead of its retry
    harness.advance(SECOND);
    finish_startup(&mut harness, &mut seq);

    // the time sync retries after its 1 s backoff, and times out again
    harness.advance(SECOND);
    harness.expect_write(&record_current_time(seq));
    seq.increment();

    // the poll runs on its schedule while the time sync waits 2 s for its next retry
    harness.advance(Duration::from_secs(2));
    harness.expect_write(&class_scan_request(class(3), seq));
    harness.process_response(&empty_response(seq.increment()));
    harness.advance(SECOND);
    harness.expect_write(&record_current_time(seq));
    harness.process_response(&empty_response(seq.increment()));
    harness.expect_write_and_respond(
        &write_last_recorded_time(seq),
        &empty_response(seq.increment()),
    );
}

// catches a removed association's time sync failure, left for the next entry, that is applied to
// the association added at its address since: the replacement's own time sync would wait out the
// removed one's backoff
#[test]
fn a_time_sync_failure_left_for_the_next_entry_goes_with_its_association() {
    let mut master = harness(Some(TimeSyncProcedure::Lan));
    let mut harness = master.begin();
    let mut seq = Sequence::default();
    report_need_time(&mut harness, Sequence::default());
    harness.expect_write_and_respond(&record_current_time(seq), &empty_response(seq.increment()));
    harness.expect_write(&write_last_recorded_time(seq));
    // still needing the time fails the time sync, whose retry is left for the next entry
    harness
        .process_response_without_running(&empty_response_custom_iin(seq.increment(), NEED_TIME));
    harness.replace_association(
        OUTSTATION,
        config(Some(TimeSyncProcedure::Lan)),
        TestApp::new(),
    );

    report_need_time(&mut harness, Sequence::default());
    harness.expect_write(&record_current_time(Sequence::default()));
}
