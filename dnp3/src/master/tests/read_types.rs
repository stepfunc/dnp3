// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Each kind of read delivers its response to the right handler with the right ReadType

use std::time::Duration;

use crate::app::{ControlField, Iin, Iin1, Iin2, Sequence};
use crate::link::LinkErrorMode;
use crate::master::association::AssociationConfig;
use crate::master::request::EventClasses;
use crate::master::session::core_harness::{create_association, MasterHarness};
use crate::master::tests::harness::link::{fragment, master_config, LinkHarness, OUTSTATION};
use crate::master::tests::harness::requests::*;
use crate::master::tests::harness::{ReadEvent, ReadEventHandler, TestApp};
use crate::master::{Classes, ReadType};
use crate::util::test_support::watchdog;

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

/// A master with an association with `config` that finished its startup, without the callbacks
/// startup made; returns the sequence of its next request
fn started(config: AssociationConfig) -> (MasterHarness, Sequence) {
    let mut seq = Sequence::default();
    let mut harness = create_association(config);
    harness.startup_procedure(&mut seq);
    harness.read_events.pop();
    (harness, seq)
}

// catches the startup integrity poll's response reported as another kind of read
#[test]
fn startup_integrity_poll_reports_startup_integrity() {
    let mut seq = Sequence::default();
    let mut harness = create_association(AssociationConfig::default());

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
    let (mut harness, mut seq) = started(config);

    harness.read_and_expect_write(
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

    let class1 = Classes::new(false, EventClasses::new(true, false, false));
    harness.expect_write_and_respond(
        &class_scan_request(class1, seq),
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
    let (mut harness, mut seq) = started(AssociationConfig::default());
    harness.add_poll(class_0(), SECOND);

    harness.advance(SECOND);
    harness.expect_write_at(SECOND, &class_0_request(seq));
    harness.process_response(&response_with_data(seq.increment()));

    assert_eq!(
        harness.read_events.pop(),
        fragment_with_data(ReadType::PeriodicPoll)
    );
}

// catches a user read's response reported as another kind of read
#[test]
fn single_read_reports_single_poll() {
    let (mut harness, mut seq) = started(AssociationConfig::default());

    let read = harness.read(class_0());
    harness.expect_write_and_respond(&class_0_request(seq), &response_with_data(seq.increment()));

    assert_eq!(read.take(), Some(Ok(())));
    assert_eq!(
        harness.read_events.pop(),
        fragment_with_data(ReadType::SinglePoll)
    );
}

// catches a read with its own handler whose response also, or only, reaches the association's
// handler, or is reported as another kind of read
#[test]
fn single_read_with_custom_handler_reports_single_poll_to_that_handler_only() {
    let (mut harness, mut seq) = started(AssociationConfig::default());

    let handler = ReadEventHandler::new();
    let mut custom_events = handler.events();
    let read = harness.read_with(class_0(), handler);
    harness.expect_write_and_respond(&class_0_request(seq), &response_with_data(seq.increment()));

    assert_eq!(read.take(), Some(Ok(())));
    assert_eq!(
        custom_events.pop(),
        fragment_with_data(ReadType::SinglePoll)
    );
    assert_eq!(harness.read_events.pop(), []);
}

// catches an unsolicited response reported as another kind of read
#[test]
fn unsolicited_response_reports_unsolicited() {
    let (mut harness, seq) = started(AssociationConfig::default());

    harness.read_and_expect_write(&unsol_with_data(seq, 7, false), &unsol_confirm(seq));

    assert_eq!(
        harness.read_events.pop(),
        fragment_with_data(ReadType::Unsolicited)
    );
}

// catches a read with its own handler, requested through the handle, whose handler the handle or
// the driver drops, so the response reaches the association's handler instead. On the Tokio
// driver, since the handle and the driver choose the request the core makes
#[tokio::test(start_paused = true)]
async fn read_with_custom_handler_through_the_handle_reports_to_that_handler() {
    watchdog(async {
        let app = TestApp::new();
        let mut app_events = app.read_events();
        let mut harness = LinkHarness::create(master_config(), LinkErrorMode::Discard, app).await;
        let handler = ReadEventHandler::new();
        let mut custom_events = handler.events();
        let association = harness.association.clone();
        let read = tokio::spawn(async move { association.read_with(class_0(), handler).await });

        let seq = Sequence::default();
        harness.expect_request(0, &class_0_request(seq)).await;
        harness
            .read(&fragment(OUTSTATION, &response_with_data(seq)))
            .await;
        assert_eq!(read.await.unwrap(), Ok(()));
        assert_eq!(
            custom_events.pop(),
            fragment_with_data(ReadType::SinglePoll)
        );
        assert_eq!(app_events.pop(), []);
    })
    .await;
}
