// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Each kind of read delivers its response to the right handler with the right ReadType

use core::time::Duration;

use crate::app::EventClasses;
use crate::app::{ControlField, Iin, Iin1, Iin2, Sequence};
use crate::master::association::AssociationConfig;
use crate::master::session::core_harness::create_association;
use crate::master::tests::harness::requests::*;
use crate::master::tests::harness::ReadEvent;
use crate::master::ReadType;

const SECOND: Duration = Duration::from_secs(1);

const CLASS_1_EVENTS: Iin = Iin::new(Iin1::new(0x02), Iin2::new(0x00));

/// a single fragment response, not requesting confirmation, with one analog input
fn response_with_data(seq: Sequence) -> Vec<u8> {
    response(
        ControlField::response(seq, true, true, false),
        Iin::default(),
        &analog_event(0x00, 7),
    )
}

fn fragment_with_data(read_type: ReadType) -> Vec<ReadEvent> {
    vec![
        ReadEvent::BeginFragment(read_type),
        ReadEvent::AnalogInput,
        ReadEvent::EndFragment(read_type),
    ]
}

// catches the startup integrity poll's response reported as another kind of read
#[test]
fn startup_integrity_poll_reports_startup_integrity() {
    let mut seq = Sequence::default();
    let mut master = create_association(AssociationConfig::default());
    let mut harness = master.begin();

    harness.expect_write_and_respond(
        &disable_unsol_request(seq),
        &empty_response(seq.increment()),
    );
    harness.expect_write_and_respond(
        &integrity_poll_request(seq),
        &response_with_data(seq.increment()),
    );
    harness.expect_write_and_respond(&enable_unsol_request(seq), &empty_response(seq.increment()));

    assert_eq!(
        harness.read_events.pop(),
        fragment_with_data(ReadType::StartupIntegrity)
    );
}

// catches the response of the event scan that IIN1 class bits start reported as another kind of
// read than a periodic poll
#[test]
fn event_scan_reports_periodic_poll() {
    let config = AssociationConfig {
        event_scan_on_events_available: EventClasses::all(),
        ..Default::default()
    };
    let mut master = create_association(config);
    let (mut harness, mut seq) = master.started();

    harness.respond_and_expect(
        &unsol_null_custom_iin(seq, CLASS_1_EVENTS),
        &unsol_confirm(seq),
    );
    assert_eq!(
        harness.read_events.pop(),
        [
            ReadEvent::BeginFragment(ReadType::Unsolicited),
            ReadEvent::EndFragment(ReadType::Unsolicited),
        ]
    );

    harness.expect_write_and_respond(
        &class_scan_request(class(1), seq),
        &response_with_data(seq.increment()),
    );

    assert_eq!(
        harness.read_events.pop(),
        fragment_with_data(ReadType::PeriodicPoll)
    );
}

// catches a periodic poll's response reported as another kind of read
#[test]
fn periodic_poll_reports_periodic_poll() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, mut seq) = master.started();
    harness.add_poll(class_0(), SECOND);

    harness.advance(SECOND);
    harness.expect_write(&class_0_request(seq));
    harness.process_response(&response_with_data(seq.increment()));

    assert_eq!(
        harness.read_events.pop(),
        fragment_with_data(ReadType::PeriodicPoll)
    );
}

// catches a user read's response reported as another kind of read
#[test]
fn single_read_reports_single_poll() {
    let mut master = create_association(AssociationConfig::default());
    let (mut harness, mut seq) = master.started();

    let read = harness.read(class_0());
    harness.expect_write_and_respond(&class_0_request(seq), &response_with_data(seq.increment()));

    assert_eq!(read.take(), Some(Ok(())));
    assert_eq!(
        harness.read_events.pop(),
        fragment_with_data(ReadType::SinglePoll)
    );
}
