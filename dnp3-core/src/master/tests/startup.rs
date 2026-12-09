// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The association's startup: DISABLE_UNSOLICITED, the integrity poll and ENABLE_UNSOLICITED in
//! order, skipping what the configuration leaves out, and the clear-restart procedure an
//! outstation's DEVICE_RESTART starts

use core::time::Duration;

use crate::app::EventClasses;
use crate::app::{FunctionCode, Iin, Iin1, Iin2, RetryStrategy, Sequence};
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorDetail;
use crate::master::request::Classes;
use crate::master::session::core_harness::{create_association, MasterHarness};
use crate::master::tests::harness::requests::*;
use crate::master::tests::harness::{AssocInfoEvent, ReadEvent};
use crate::master::{ReadRequest, TaskType};

const DEVICE_RESTART: Iin = Iin::new(Iin1::new(0x80), Iin2::new(0x00));

fn started(task_type: TaskType, function: FunctionCode, seq: u8) -> AssocInfoEvent {
    AssocInfoEvent::TaskStart(task_type, function, Sequence::new(seq))
}

fn succeeded(task_type: TaskType, function: FunctionCode, seq: u8) -> AssocInfoEvent {
    AssocInfoEvent::TaskSuccess(task_type, function, Sequence::new(seq))
}

const DISABLE_UNSOLICITED: (TaskType, FunctionCode) = (
    TaskType::DisableUnsolicited,
    FunctionCode::DisableUnsolicited,
);
const STARTUP_INTEGRITY: (TaskType, FunctionCode) =
    (TaskType::StartupIntegrity, FunctionCode::Read);
const ENABLE_UNSOLICITED: (TaskType, FunctionCode) =
    (TaskType::EnableUnsolicited, FunctionCode::EnableUnsolicited);

// catches startup tasks out of order, or each one reported with the wrong type, function or
// sequence, or the next one started before the one before succeeds
#[test]
fn master_startup_procedure() {
    let mut seq = Sequence::default();
    let mut master = create_association(AssociationConfig::default());
    let mut harness = master.begin();
    let (disable, integrity, enable) = (DISABLE_UNSOLICITED, STARTUP_INTEGRITY, ENABLE_UNSOLICITED);

    assert_eq!(
        harness.assoc_events.pop(),
        [started(disable.0, disable.1, 0)]
    );

    harness.expect_write_and_respond(
        &disable_unsol_request(seq),
        &empty_response(seq.increment()),
    );
    assert_eq!(
        harness.assoc_events.pop(),
        [
            succeeded(disable.0, disable.1, 0),
            started(integrity.0, integrity.1, 1),
        ]
    );

    harness.expect_write_and_respond(
        &integrity_poll_request(seq),
        &empty_response(seq.increment()),
    );
    assert_eq!(
        harness.assoc_events.pop(),
        [
            succeeded(integrity.0, integrity.1, 1),
            started(enable.0, enable.1, 2),
        ]
    );

    harness.expect_write_and_respond(&enable_unsol_request(seq), &empty_response(seq.increment()));
    assert_eq!(
        harness.assoc_events.pop(),
        [succeeded(enable.0, enable.1, 2)]
    );
}

/// Respond to the request with this sequence with CON set, and expect the master to confirm it
fn respond_with_con(harness: &mut MasterHarness, seq: &mut Sequence) {
    let current = seq.increment();
    harness.respond_and_expect(
        &with_con(empty_response(current)),
        &solicited_confirm(current),
    );
}

// catches an automatic task that sends its next request, or lets the next task start, before it
// confirms a response that asks for a confirm, at startup and after a restart
#[test]
fn automatic_tasks_confirm_responses_with_con_before_the_next_request() {
    let mut seq = Sequence::default();
    let mut master = create_association(AssociationConfig::default());
    let mut harness = master.begin();

    harness.expect_write(&disable_unsol_request(seq));
    respond_with_con(&mut harness, &mut seq);
    harness.expect_write_and_respond(
        &integrity_poll_request(seq),
        &empty_response(seq.increment()),
    );
    harness.expect_write(&enable_unsol_request(seq));
    respond_with_con(&mut harness, &mut seq);

    harness.respond_and_expect(&unsol_null(seq, true), &unsol_confirm(seq));
    harness.expect_write(&clear_restart_iin(seq));
    respond_with_con(&mut harness, &mut seq);
    harness.expect_write_and_respond(
        &integrity_poll_request(seq),
        &empty_response(seq.increment()),
    );
    harness.expect_write_and_respond(&enable_unsol_request(seq), &empty_response(seq.increment()));
}

// catches a startup that stops when DISABLE_UNSOLICITED is rejected by IIN2, and an integrity
// poll rejected by IIN2 without data that isn't counted as done, so startup doesn't go on
#[test]
fn startup_continues_when_auto_tasks_return_iin2_errors() {
    let mut seq = Sequence::default();
    let mut master = create_association(AssociationConfig::default());
    let mut harness = master.begin();
    let (disable, integrity, enable) = (DISABLE_UNSOLICITED, STARTUP_INTEGRITY, ENABLE_UNSOLICITED);
    assert_eq!(
        harness.assoc_events.pop(),
        [started(disable.0, disable.1, 0)]
    );

    let iin = Iin::new(Iin1::default(), Iin2::NO_FUNC_CODE_SUPPORT);
    harness.expect_write_and_respond(
        &disable_unsol_request(seq),
        &empty_response_custom_iin(seq.increment(), iin),
    );
    assert_eq!(
        harness.assoc_events.pop(),
        [
            AssocInfoEvent::TaskFailure(disable.0, TaskErrorDetail::RejectedByIin2(iin).into()),
            started(integrity.0, integrity.1, 1),
        ]
    );

    let iin = Iin::new(Iin1::default(), Iin2::PARAMETER_ERROR);
    harness.expect_write_and_respond(
        &integrity_poll_request(seq),
        &empty_response_custom_iin(seq.increment(), iin),
    );
    assert_eq!(
        harness.assoc_events.pop(),
        [
            succeeded(integrity.0, integrity.1, 1),
            started(enable.0, enable.1, 2),
        ]
    );
    harness.expect_write(&enable_unsol_request(seq));
}

// catches an integrity poll sent with no classes configured, at startup or after a restart
#[test]
fn master_startup_procedure_skips_integrity_poll_if_none() {
    let config = AssociationConfig {
        startup_integrity_classes: Classes::none(),
        ..Default::default()
    };
    let mut seq = Sequence::default();
    let mut master = create_association(config);
    let mut harness = master.begin();

    harness.expect_write_and_respond(
        &disable_unsol_request(seq),
        &empty_response(seq.increment()),
    );
    harness.expect_write_and_respond(&enable_unsol_request(seq), &empty_response(seq.increment()));

    harness.respond_and_expect(&unsol_null(seq, true), &unsol_confirm(seq));
    harness.expect_write_and_respond(&clear_restart_iin(seq), &empty_response(seq.increment()));
    harness.expect_write_and_respond(&enable_unsol_request(seq), &empty_response(seq.increment()));
}

// catches DISABLE_UNSOLICITED or ENABLE_UNSOLICITED sent with no classes configured
#[test]
fn master_startup_procedure_skips_disable_unsol_if_none() {
    let config = AssociationConfig {
        disable_unsol_classes: EventClasses::none(),
        enable_unsol_classes: EventClasses::none(),
        ..Default::default()
    };
    let mut seq = Sequence::default();
    let mut master = create_association(config);
    let mut harness = master.begin();

    harness.expect_write_and_respond(
        &integrity_poll_request(seq),
        &empty_response(seq.increment()),
    );
}

// catches DISABLE_UNSOLICITED or ENABLE_UNSOLICITED sent for every event class, or for the other
// one's classes, instead of the classes configured for it
#[test]
fn master_startup_procedure_names_only_the_configured_classes() {
    let disable = EventClasses::new(false, true, false);
    let enable = EventClasses::new(true, false, true);
    let config = AssociationConfig {
        disable_unsol_classes: disable,
        enable_unsol_classes: enable,
        ..Default::default()
    };
    let mut seq = Sequence::default();
    let mut master = create_association(config);
    let mut harness = master.begin();

    harness.expect_write_and_respond(
        &unsolicited_request(FunctionCode::DisableUnsolicited, disable, seq),
        &empty_response(seq.increment()),
    );
    harness.expect_write_and_respond(
        &integrity_poll_request(seq),
        &empty_response(seq.increment()),
    );
    harness.expect_write_and_respond(
        &unsolicited_request(FunctionCode::EnableUnsolicited, enable, seq),
        &empty_response(seq.increment()),
    );
}

// catches a DEVICE_RESTART reported during startup that waits for the rest of startup instead of
// clearing the restart as soon as DISABLE_UNSOLICITED completes
#[test]
fn clear_restart_iin_is_higher_priority() {
    let mut seq = Sequence::default();
    let mut master = create_association(AssociationConfig::default());
    let mut harness = master.begin();

    harness.expect_write(&disable_unsol_request(seq));
    // before DISABLE_UNSOLICITED is answered
    harness.respond_and_expect(&unsol_null(seq, true), &unsol_confirm(seq));
    harness.process_response(&empty_response(seq.increment()));

    harness.expect_write_and_respond(&clear_restart_iin(seq), &empty_response(seq.increment()));
    harness.expect_write_and_respond(
        &integrity_poll_request(seq),
        &empty_response(seq.increment()),
    );
    harness.expect_write_and_respond(&enable_unsol_request(seq), &empty_response(seq.increment()));
}

// catches an outstation's DEVICE_RESTART after startup that doesn't clear the restart and run the
// integrity poll and ENABLE_UNSOLICITED again
#[test]
fn outstation_restart_procedure() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, mut seq) = master.started();

    harness.respond_and_expect(&unsol_null(seq, true), &unsol_confirm(seq));
    harness.expect_write_and_respond(&clear_restart_iin(seq), &empty_response(seq.increment()));
    harness.expect_write_and_respond(
        &integrity_poll_request(seq),
        &empty_response(seq.increment()),
    );
    harness.expect_write_and_respond(&enable_unsol_request(seq), &empty_response(seq.increment()));
}

// catches DEVICE_RESTART noticed only in unsolicited responses: a user read's response reports it
// too, and the read still succeeds
#[test]
fn detect_restart_in_read_response() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, mut seq) = master.started();

    let read = harness.read(ReadRequest::new().add_classes(Classes::all()));
    harness.expect_write_and_respond(
        &integrity_poll_request(seq),
        &empty_response_custom_iin(seq.increment(), DEVICE_RESTART),
    );
    assert_eq!(read.take(), Some(Ok(())));

    harness.expect_write_and_respond(&clear_restart_iin(seq), &empty_response(seq.increment()));
    harness.expect_write_and_respond(
        &integrity_poll_request(seq),
        &empty_response(seq.increment()),
    );
    harness.expect_write_and_respond(&enable_unsol_request(seq), &empty_response(seq.increment()));
}

// catches unsolicited data accepted, or confirmed, before the integrity poll after a restart
// completes: the outstation would never repeat it, and the poll reports the current values
#[test]
fn ignore_unsolicited_response_with_data_before_first_integrity_poll() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, mut seq) = master.started();
    let mut unsol_seq = Sequence::default();

    harness.respond_and_expect(
        &unsol_null(unsol_seq, true),
        &unsol_confirm(unsol_seq.increment()),
    );
    harness.expect_write_and_respond(&clear_restart_iin(seq), &empty_response(seq.increment()));
    // never answered
    harness.expect_write(&integrity_poll_request(seq.increment()));

    harness.process_response(&unsol_with_data(unsol_seq, 42, true));
    assert_eq!(harness.read_events.count(ReadEvent::AnalogInput), 0);
    harness.expect_nothing_sent();
    // not confirmed: once the integrity poll times out, the next request clears the restart the
    // response reported again
    harness.advance_to_next_deadline();
    assert_eq!(harness.elapsed(), Duration::from_secs(1));
    harness.expect_write(&clear_restart_iin(seq));
    harness.process_response(&empty_response(seq.increment()));
    // and the integrity poll is retried after its retry delay
    harness.advance_to_next_deadline();
    assert_eq!(harness.elapsed(), Duration::from_secs(2));
    harness.expect_write(&integrity_poll_request(seq));
    harness.process_response(&empty_response(seq.increment()));
    harness.expect_write_and_respond(&enable_unsol_request(seq), &empty_response(seq.increment()));
}

// catches a startup task that isn't retried after it times out, or is retried before or after
// the 1 s response timeout plus a retry delay that starts at 1 s and doubles
#[test]
fn master_startup_retry_procedure() {
    let config = AssociationConfig {
        auto_tasks_retry_strategy: RetryStrategy::new(
            Duration::from_secs(1),
            Duration::from_secs(3),
        ),
        ..Default::default()
    };
    let mut seq = Sequence::default();
    let mut master = create_association(config);
    let mut harness = master.begin();

    harness.expect_write(&disable_unsol_request(seq.increment()));

    // the 1 second response timeout, then the minimum retry delay
    harness.advance(Duration::from_secs(2));
    harness.expect_write(&disable_unsol_request(seq.increment()));

    // the response timeout, then the doubled retry delay
    harness.advance(Duration::from_secs(3));
    harness.expect_write(&disable_unsol_request(seq));
    harness.process_response(&empty_response(seq.increment()));

    harness.expect_write_and_respond(
        &integrity_poll_request(seq),
        &empty_response(seq.increment()),
    );
    harness.expect_write_and_respond(&enable_unsol_request(seq), &empty_response(seq.increment()));
}
