// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The automatic tasks the outstation's IIN bits start: integrity and event scans, clearing the
//! restart bit and time sync, how they're retried, and when they run again

use core::time::Duration;

use crate::app::EventClasses;
use crate::app::Sequence;
use crate::app::{ControlField, FunctionCode, Iin, Iin1, Iin2};
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorDetail;
use crate::master::session::core_harness::{
    create_association, create_association_with_time, MasterHarness, TestMaster,
};
use crate::master::tests::harness::requests::{
    class, class_scan_request, clear_restart_iin, empty_response, empty_response_custom_iin,
    enable_unsol_request, integrity_poll_request, record_current_time, response, solicited_confirm,
    unsol_confirm, unsol_null, unsol_null_custom_iin, write_last_recorded_time,
};
use crate::master::tests::harness::{AssocInfoEvent, TestTime};
use crate::master::tests::time_sync::NEED_TIME;
use crate::master::{Classes, TaskType, TimeSyncProcedure};
use crate::util::test_support::named_case;

const BUFFER_OVERFLOW: Iin = Iin::new(Iin1::new(0x00), Iin2::new(0x08));
const CLASS_1_EVENTS: Iin = Iin::new(Iin1::new(0x02), Iin2::new(0x00));
const CLASS_2_EVENTS: Iin = Iin::new(Iin1::new(0x04), Iin2::new(0x00));
const DEVICE_RESTART: Iin = Iin::new(Iin1::new(0x80), Iin2::new(0x00));
const RESTART_AND_NO_FUNC_CODE_SUPPORT: Iin = Iin::new(Iin1::new(0x80), Iin2::new(0x01));
const NEED_TIME_AND_NO_FUNC_CODE_SUPPORT: Iin = Iin::new(Iin1::new(0x10), Iin2::new(0x01));

const COLD_RESTART: u8 = 0x0D;

/// A request the master sends, given its sequence number
type Request = fn(Sequence) -> Vec<u8>;

const fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

/// A session of `master`'s association that has run the default startup sequence, then received
/// and confirmed an unsolicited null response reporting `iin`
fn started_and_reporting(master: &mut TestMaster, iin: Iin) -> (MasterHarness<'_>, Sequence) {
    let (mut harness, seq) = master.started();
    harness.respond_and_expect(&unsol_null_custom_iin(seq, iin), &unsol_confirm(seq));
    (harness, seq)
}

/// Nothing is sent until the default keep-alive, 60 seconds after the outstation was last heard
fn expect_nothing_until_the_keep_alive(harness: &mut MasterHarness) {
    harness.advance(secs(60));
    harness.expect_link_status_request();
}

// catches an integrity scan started by EVENT_BUFFER_OVERFLOW whatever the config says, or never
#[test]
fn buffer_overflow_starts_an_integrity_scan_only_if_configured() {
    for enabled in [true, false] {
        named_case(enabled, || {
            let config = AssociationConfig {
                auto_integrity_scan_on_buffer_overflow: enabled,
                ..Default::default()
            };
            let mut master = create_association(config);
            let (mut harness, mut seq) = started_and_reporting(&mut master, BUFFER_OVERFLOW);
            if enabled {
                harness.expect_write_and_respond(
                    &integrity_poll_request(seq),
                    &empty_response(seq.increment()),
                );
            }
            expect_nothing_until_the_keep_alive(&mut harness);
        });
    }
}

// catches an event scan started for a class reported available that the config leaves out, or
// none for one it includes
#[test]
fn events_available_start_a_scan_only_of_the_configured_classes() {
    let cases = [
        ("all", EventClasses::all(), true),
        (
            "classes 2 and 3",
            EventClasses::new(false, true, true),
            false,
        ),
        ("none", EventClasses::none(), false),
    ];
    for (name, classes, scans) in cases {
        named_case(name, || {
            let config = AssociationConfig {
                event_scan_on_events_available: classes,
                ..Default::default()
            };
            let mut master = create_association(config);
            let (mut harness, seq) = started_and_reporting(&mut master, CLASS_1_EVENTS);
            if scans {
                harness.expect_write_and_respond(
                    &class_scan_request(class(1), seq),
                    &empty_response(seq),
                );
            }
            expect_nothing_until_the_keep_alive(&mut harness);
        });
    }
}

/// Make a cold restart that the outstation rejects with `iin`, which also has IIN1 bits set
fn cold_restart_rejected_with(harness: &mut MasterHarness, seq: &mut Sequence, iin: Iin) {
    let restart = harness.cold_restart();
    harness.expect_write_and_respond(
        &[0xC0 | seq.value(), COLD_RESTART],
        &empty_response_custom_iin(seq.increment(), iin),
    );
    assert_eq!(
        restart.take(),
        Some(Err(TaskErrorDetail::RejectedByIin2(iin).into()))
    );
}

// catches IIN1 bits ignored in a response that fails its task: the automatic task they call for
// would never run
#[test]
fn iin1_bits_in_a_rejected_response_start_their_automatic_task_at_once() {
    let lan_time_sync = AssociationConfig {
        auto_time_sync: Some(TimeSyncProcedure::Lan),
        ..AssociationConfig::quiet()
    };
    let cases: [(&str, AssociationConfig, Iin, Request); 2] = [
        (
            "DEVICE_RESTART",
            AssociationConfig::quiet(),
            RESTART_AND_NO_FUNC_CODE_SUPPORT,
            clear_restart_iin,
        ),
        (
            "NEED_TIME",
            lan_time_sync,
            NEED_TIME_AND_NO_FUNC_CODE_SUPPORT,
            record_current_time,
        ),
    ];
    for (name, config, iin, next) in cases {
        named_case(name, || {
            let mut seq = Sequence::default();
            let mut master = create_association(config);
            let mut harness = master.begin();
            cold_restart_rejected_with(&mut harness, &mut seq, iin);
            harness.expect_write(&next(seq));
        });
    }
}

// catches a rejected clear restart retried at once, which would flood an outstation that can't
// clear the bit
#[test]
fn rejected_clear_restart_retries_after_the_backoff() {
    let mut seq = Sequence::default();
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    cold_restart_rejected_with(&mut harness, &mut seq, RESTART_AND_NO_FUNC_CODE_SUPPORT);

    // the outstation rejects the clear restart and still reports the restart
    harness.expect_write_and_respond(
        &clear_restart_iin(seq),
        &empty_response_custom_iin(seq.increment(), RESTART_AND_NO_FUNC_CODE_SUPPORT),
    );

    // the master retries after the minimum retry delay
    harness.advance(secs(1));
    harness.expect_write(&clear_restart_iin(seq));
    harness.process_response(&empty_response(seq.increment()));
}

// catches a restart reported in a rejected ENABLE_UNSOLICITED that doesn't start the sequence over
#[test]
fn rejected_enable_unsolicited_with_restart_iin_is_repeated_after_the_restart_is_cleared() {
    let config = AssociationConfig {
        enable_unsol_classes: EventClasses::all(),
        ..AssociationConfig::quiet()
    };
    let mut seq = Sequence::default();
    let mut master = create_association(config);
    let mut harness = master.begin();

    // the outstation rejects ENABLE_UNSOLICITED and reports a restart
    harness.expect_write_and_respond(
        &enable_unsol_request(seq),
        &empty_response_custom_iin(seq.increment(), RESTART_AND_NO_FUNC_CODE_SUPPORT),
    );
    harness.expect_write_and_respond(&clear_restart_iin(seq), &empty_response(seq.increment()));

    // the restart starts the sequence over, so ENABLE_UNSOLICITED is sent again
    harness.expect_write_and_respond(&enable_unsol_request(seq), &empty_response(seq.increment()));

    harness.expect_silence_for(secs(60));
}

/// The response timeout set by the harness plus the default minimum retry delay
const TIMEOUT_AND_FIRST_RETRY: Duration = Duration::from_secs(2);

/// Let `request`, sent at once, go unanswered, and expect the master to send `retry` exactly
/// [`TIMEOUT_AND_FIRST_RETRY`] later
fn expect_retry(harness: &mut MasterHarness, request: &[u8], retry: &[u8]) {
    harness.expect_write(request);
    harness.advance(TIMEOUT_AND_FIRST_RETRY);
    harness.expect_write(retry);
}

/// An auto task whose first request goes unanswered
struct RetryCase {
    name: &'static str,
    config: AssociationConfig,
    /// IIN reported in an unsolicited null response to start the task, when the config alone
    /// doesn't
    trigger: Option<Iin>,
    /// The request that times out and is retried
    request: Request,
    /// The requests that complete the task after the retry is answered
    then: &'static [Request],
}

fn retry_cases() -> [RetryCase; 4] {
    [
        RetryCase {
            name: "startup integrity scan",
            config: AssociationConfig {
                startup_integrity_classes: Classes::all(),
                ..AssociationConfig::quiet()
            },
            trigger: None,
            request: integrity_poll_request,
            then: &[],
        },
        RetryCase {
            name: "event scan",
            config: AssociationConfig {
                event_scan_on_events_available: EventClasses::all(),
                ..AssociationConfig::quiet()
            },
            trigger: Some(CLASS_1_EVENTS),
            request: |seq| class_scan_request(class(1), seq),
            then: &[],
        },
        RetryCase {
            name: "ENABLE_UNSOLICITED",
            config: AssociationConfig {
                enable_unsol_classes: EventClasses::all(),
                ..AssociationConfig::quiet()
            },
            trigger: None,
            request: enable_unsol_request,
            then: &[],
        },
        RetryCase {
            name: "LAN time sync",
            config: AssociationConfig {
                auto_time_sync: Some(TimeSyncProcedure::Lan),
                ..AssociationConfig::quiet()
            },
            trigger: Some(NEED_TIME),
            request: record_current_time,
            then: &[write_last_recorded_time],
        },
    ]
}

// catches an auto task that times out and is retried at once, or after another delay, and the
// rest of a retried task held up
#[test]
fn auto_tasks_retry_after_the_backoff_on_timeout() {
    for case in retry_cases() {
        named_case(case.name, || {
            let mut seq = Sequence::default();
            let mut master = create_association_with_time(case.config, TestTime::Fixed);
            let mut harness = master.begin();

            if let Some(iin) = case.trigger {
                harness.respond_and_expect(
                    &unsol_null_custom_iin(Sequence::default(), iin),
                    &unsol_confirm(Sequence::default()),
                );
            }

            expect_retry(
                &mut harness,
                &(case.request)(seq.increment()),
                &(case.request)(seq),
            );
            harness.process_response(&empty_response(seq.increment()));
            // the rest of the task follows the retry without delay
            for request in case.then {
                harness.expect_write(&request(seq));
                harness.process_response(&empty_response(seq.increment()));
            }

            harness.expect_silence_for(secs(60));
        });
    }
}

// catches a backoff that doesn't grow on repeated timeouts, or that a new restart doesn't reset
#[test]
fn clear_restart_backoff_grows_on_timeouts_and_resets_after_success() {
    let mut seq = Sequence::default();
    let mut unsol_seq = Sequence::default();
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();

    harness.respond_and_expect(&unsol_null(unsol_seq, true), &unsol_confirm(unsol_seq));
    unsol_seq.increment();

    // a timeout, then the minimum retry delay: sent at 0 s, then 2 s
    expect_retry(
        &mut harness,
        &clear_restart_iin(seq.increment()),
        &clear_restart_iin(seq),
    );
    seq.increment();
    // the retry times out too, at 3 s, and the delay doubles
    harness.advance(secs(3));
    harness.expect_write(&clear_restart_iin(seq));
    harness.process_response(&empty_response(seq.increment()));
    harness.expect_silence_for(secs(60));

    // a new restart starts over from the minimum retry delay
    harness.respond_and_expect(&unsol_null(unsol_seq, true), &unsol_confirm(unsol_seq));
    expect_retry(
        &mut harness,
        &clear_restart_iin(seq.increment()),
        &clear_restart_iin(seq),
    );
    harness.process_response(&empty_response(seq));

    harness.expect_silence_for(secs(60));
}

// catches a clear restart repeated after the outstation rejects it without reporting the restart
#[test]
fn clear_restart_rejected_without_restart_iin_is_not_repeated() {
    let mut seq = Sequence::default();
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    harness.respond_and_expect(
        &unsol_null(Sequence::default(), true),
        &unsol_confirm(Sequence::default()),
    );

    harness.expect_write_and_respond(
        &clear_restart_iin(seq),
        &empty_response_custom_iin(
            seq.increment(),
            Iin::new(Iin1::default(), Iin2::NO_FUNC_CODE_SUPPORT),
        ),
    );

    harness.expect_silence_for(secs(60));
}

/// g2v1 with an 8-bit count of 1: index 0, flags 0x81
const BINARY_EVENT: &[u8] = &[2, 1, 0x17, 1, 0, 0x81];

/// One fragment of a multi-fragment response with one binary input event, requesting confirmation
/// unless it's the last
fn event_fragment(seq: Sequence, fir: bool, fin: bool, iin: Iin) -> Vec<u8> {
    response(
        ControlField::response(seq, fir, fin, !fin),
        iin,
        BINARY_EVENT,
    )
}

/// A response with one binary input event, reporting `iin`
fn event_response(seq: Sequence, iin: Iin) -> Vec<u8> {
    event_fragment(seq, true, true, iin)
}

/// A master with an association that scans every event class
fn scanning_events() -> TestMaster {
    let config = AssociationConfig {
        event_scan_on_events_available: EventClasses::all(),
        ..AssociationConfig::quiet()
    };
    create_association(config)
}

/// A session of `master`, from [`scanning_events`], after the outstation reports class 1 events,
/// with the class 1 scan that follows at once, with sequence `seq`, already expected
fn class_1_scan_started(master: &mut TestMaster, seq: Sequence) -> MasterHarness<'_> {
    let mut harness = master.begin();
    harness.respond_and_expect(
        &unsol_null_custom_iin(Sequence::default(), CLASS_1_EVENTS),
        &unsol_confirm(Sequence::default()),
    );
    harness.expect_write(&class_scan_request(class(1), seq));
    harness
}

// catches an event scan that isn't repeated while its responses return events and report more,
// waits before repeating, or repeats the classes first asked for instead of those last reported
#[test]
fn event_scan_whose_response_still_reports_events_runs_again_at_once() {
    let mut seq = Sequence::default();
    let mut master = scanning_events();
    let mut harness = class_1_scan_started(&mut master, seq);

    // the response returns events, and reports that more class 1 events are available
    harness.process_response(&event_response(seq.increment(), CLASS_1_EVENTS));
    // the scan runs again at once, reading the classes the last response reported
    harness.expect_write_and_respond(
        &class_scan_request(class(1), seq),
        &event_response(seq.increment(), CLASS_2_EVENTS),
    );
    harness.expect_write_and_respond(
        &class_scan_request(class(2), seq),
        &empty_response(seq.increment()),
    );

    harness.expect_silence_for(secs(60));
}

// catches an event scan repeated after a response that returns no events, or that rejects part of
// the request in any fragment: an outstation that keeps reporting events would be scanned in a loop
#[test]
fn event_scan_is_not_repeated_after_a_response_without_events_or_with_a_request_error() {
    /// The outstation's answer to the scan, given its sequence number
    type Answer = fn(&mut MasterHarness, &mut Sequence);
    let cases: [(&str, Answer); 3] = [
        ("events reported but none returned", |harness, seq| {
            harness.process_response(&empty_response_custom_iin(seq.increment(), CLASS_1_EVENTS));
        }),
        ("events returned with OBJECT_UNKNOWN", |harness, seq| {
            let object_unknown = Iin::new(CLASS_1_EVENTS.iin1, Iin2::OBJECT_UNKNOWN);
            harness.process_response(&event_response(seq.increment(), object_unknown));
        }),
        ("PARAMETER_ERROR in an earlier fragment", |harness, seq| {
            let parameter_error = Iin::new(CLASS_1_EVENTS.iin1, Iin2::PARAMETER_ERROR);
            let first = seq.increment();
            harness.respond_and_expect(
                &event_fragment(first, true, false, parameter_error),
                &solicited_confirm(first),
            );
            harness.process_response(&event_fragment(
                seq.increment(),
                false,
                true,
                CLASS_1_EVENTS,
            ));
        }),
    ];
    for (name, answer) in cases {
        named_case(name, || {
            let mut seq = Sequence::default();
            let mut master = scanning_events();
            let mut harness = class_1_scan_started(&mut master, seq);
            answer(&mut harness, &mut seq);
            harness.expect_silence_for(secs(60));
        });
    }
}

// catches IIN2 bits other than the request errors stopping an event scan from repeating
#[test]
fn event_scan_with_iin2_bits_other_than_request_errors_runs_again_at_once() {
    let mut seq = Sequence::default();
    let mut master = scanning_events();
    let mut harness = class_1_scan_started(&mut master, seq);

    // the outstation returns events and reports more, along with a corrupt configuration
    let config_corrupt = Iin::new(CLASS_1_EVENTS.iin1, Iin2::CONFIG_CORRUPT);
    harness.process_response(&event_response(seq.increment(), config_corrupt));
    harness.expect_write_and_respond(
        &class_scan_request(class(1), seq),
        &empty_response(seq.increment()),
    );

    harness.expect_silence_for(secs(60));
}

/// Expect the request with the next sequence at once, and answer it with an empty response
/// carrying `iin`
fn answer(harness: &mut MasterHarness, seq: &mut Sequence, request: Request, iin: Iin) {
    harness.expect_write_and_respond(
        &request(*seq),
        &empty_response_custom_iin(seq.increment(), iin),
    );
}

// catches a restart reported during the startup sequence that doesn't start it over once the
// restart bit is cleared
#[test]
fn restart_iin_in_integrity_or_enable_unsolicited_response_starts_the_sequence_over() {
    let config = AssociationConfig {
        startup_integrity_classes: Classes::all(),
        enable_unsol_classes: EventClasses::all(),
        ..AssociationConfig::quiet()
    };
    let mut seq = Sequence::default();
    let mut master = create_association(config);
    let mut harness = master.begin();
    let none = Iin::default();

    // the outstation reports a restart in its response to the startup integrity scan
    answer(
        &mut harness,
        &mut seq,
        integrity_poll_request,
        DEVICE_RESTART,
    );
    answer(&mut harness, &mut seq, clear_restart_iin, none);
    // and again in its response to ENABLE_UNSOLICITED
    answer(&mut harness, &mut seq, integrity_poll_request, none);
    answer(&mut harness, &mut seq, enable_unsol_request, DEVICE_RESTART);
    answer(&mut harness, &mut seq, clear_restart_iin, none);
    answer(&mut harness, &mut seq, integrity_poll_request, none);
    answer(&mut harness, &mut seq, enable_unsol_request, none);

    harness.expect_silence_for(secs(60));
}

// catches a clear restart answered with the restart bit still set that's reported as a success,
// or retried at once
#[test]
fn clear_restart_answered_with_restart_iin_reports_failure_and_retries_after_the_backoff() {
    let mut seq = Sequence::default();
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    harness.respond_and_expect(
        &unsol_null(Sequence::default(), true),
        &unsol_confirm(Sequence::default()),
    );

    // the outstation accepts the clear restart, but still reports the restart
    harness.expect_write_and_respond(
        &clear_restart_iin(seq),
        &empty_response_custom_iin(seq.increment(), DEVICE_RESTART),
    );

    harness.advance(secs(1));
    harness.expect_write(&clear_restart_iin(seq));
    harness.process_response(&empty_response(seq.increment()));
    harness.expect_silence_for(secs(60));

    assert_eq!(
        harness.assoc_events.pop(),
        vec![
            AssocInfoEvent::Unsolicited(false, Sequence::new(0)),
            AssocInfoEvent::TaskStart(
                TaskType::ClearRestartBit,
                FunctionCode::Write,
                Sequence::new(0)
            ),
            AssocInfoEvent::TaskFailure(
                TaskType::ClearRestartBit,
                TaskErrorDetail::UnexpectedResponseHeaders.into(),
            ),
            AssocInfoEvent::TaskStart(
                TaskType::ClearRestartBit,
                FunctionCode::Write,
                Sequence::new(1)
            ),
            AssocInfoEvent::TaskSuccess(
                TaskType::ClearRestartBit,
                FunctionCode::Write,
                Sequence::new(1)
            ),
        ]
    );
}
