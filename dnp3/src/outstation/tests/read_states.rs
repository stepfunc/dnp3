// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! READs of ranges, counts and classes, and what a hard link drop does to the events a READ sent
//! and the master didn't confirm. The drop runs on the Tokio driver, whose teardown it checks

use crate::app::measurement::*;
use crate::app::*;
use crate::decode::DecodeLevel;
use crate::master::EventClasses;
use crate::outstation::database::*;
use crate::outstation::tests::harness::core_harness::new_harness;
use crate::outstation::tests::harness::link::{from_master, LinkHarness, MASTER};
use crate::outstation::tests::harness::*;
use crate::outstation::ClassCount;
use crate::util::test_support::{named_case, watchdog};

const EMPTY_READ: &[u8] = &[0xC0, 0x01];
const READ_CLASS_123: &[u8] = &[0xC0, 0x01, 60, 2, 0x06, 60, 3, 0x06, 60, 4, 0x06];

/// the response with CON to a READ that carries binary input 0's event, with `iin1`
fn binary_event_response(iin1: u8) -> Vec<u8> {
    with_objects(solicited(0, true, iin1, 0), &g2v1_events(0..1))
}

#[test]
fn empty_read_yields_empty_response() {
    let mut harness = new_harness(get_default_config());
    harness.test_request_response(EMPTY_READ, &empty_response(0, 0));
}

fn create_one_analog_with_value_42(database: &mut Database) {
    database.add(0, Some(EventClass::Class1), AnalogInputConfig::default());
    database.update(
        0,
        &AnalogInput::new(42.0, Flags::ONLINE, Time::Synchronized(Timestamp::new(0))),
        UpdateOptions::no_event(),
    );
}

fn create_five_binary_inputs_with_odd_indices_true(database: &mut Database) {
    for i in 0..5 {
        database.add(i, Some(EventClass::Class1), BinaryInputConfig::default());
        database.update(
            i,
            &BinaryInput::new(
                i % 2 == 1,
                Flags::ONLINE,
                Time::Synchronized(Timestamp::new(0)),
            ),
            UpdateOptions::no_event(),
        );
    }
}

/// g30v1 of analog input 0 with flags ONLINE and value 42, with a 2-byte start and stop
const G30V1_0_TO_0: &[u8] = &[
    0x1E, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01, 0x2A, 0x00, 0x00, 0x00,
];

/// what a test adds to the database
type Points = fn(&mut Database);

#[test]
fn reads_a_range_in_the_requested_or_the_default_variation() {
    // (case, the points, the READ's objects, the response's objects)
    let cases: [(&str, Points, &[u8], &[u8]); 4] = [
        (
            "g30v1 with a 1-byte range",
            create_one_analog_with_value_42,
            &[0x1E, 0x01, 0x00, 0x00, 0x00],
            G30V1_0_TO_0,
        ),
        (
            "g30v0 with a 1-byte range, answered with g30v1",
            create_one_analog_with_value_42,
            &[0x1E, 0x00, 0x00, 0x00, 0x00],
            G30V1_0_TO_0,
        ),
        (
            "g1v2 with a 2-byte range",
            create_five_binary_inputs_with_odd_indices_true,
            &[0x01, 0x02, 0x01, 0x01, 0x00, 0x03, 0x00],
            // flags ONLINE and states true, false, true
            &[0x01, 0x02, 0x01, 0x01, 0x00, 0x03, 0x00, 0x81, 0x01, 0x81],
        ),
        (
            "g1v0 with a 2-byte range, answered with packed g1v1",
            create_five_binary_inputs_with_odd_indices_true,
            &[0x01, 0x00, 0x01, 0x01, 0x00, 0x03, 0x00],
            // states true, false, true in the low bits
            &[0x01, 0x01, 0x01, 0x01, 0x00, 0x03, 0x00, 0x05],
        ),
    ];

    for (case, points, objects, response) in cases {
        named_case(case, || {
            let mut harness = new_harness(get_default_config());
            harness.transaction(points);

            harness.test_request_response(
                &with_objects([0xC0, 0x01], objects),
                &with_objects(empty_response(0, 0), response),
            );
        });
    }
}

fn create_binary_and_two_events(database: &mut Database) {
    database.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    for value in [true, false] {
        database.update(
            0,
            &BinaryInput::new(value, Flags::ONLINE, Time::Synchronized(Timestamp::new(0))),
            UpdateOptions::default(),
        );
    }
}

#[test]
fn can_read_count_of_events_at_both_widths() {
    // g2v0 with a count of 1, as a 1-byte and a 2-byte count
    let cases: [(&str, &[u8]); 2] = [
        ("1-byte count", &[0xC0, 0x01, 0x02, 0x00, 0x07, 0x01]),
        ("2-byte count", &[0xC0, 0x01, 0x02, 0x00, 0x08, 0x01, 0x00]),
    ];
    for (case, request) in cases {
        named_case(case, || {
            let mut harness = new_harness(get_default_config());
            harness.transaction(create_binary_and_two_events);

            // only the first event, with class 1 events still pending
            harness.test_request_response(
                request,
                &binary_event_response(iin1::RESTART | iin1::CLASS_1),
            );
            harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
        });
    }
}

/// An outstation on the Tokio driver whose READ sent binary input 0's event, which the master
/// hasn't confirmed
async fn unconfirmed_event_harness() -> LinkHarness {
    let mut harness = LinkHarness::new(get_default_config(), DecodeLevel::nothing());
    harness.handle.database.transaction(add_binary_event);
    harness.send(&from_master(READ_CLASS_123)).await;
    harness
        .expect_response(MASTER, &binary_event_response(iin1::RESTART))
        .await;
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
    harness
}

// Regression test for #423: an event transmitted but not confirmed before a hard link drop must be
// retained and re-armed on the next connection against the same database: advertised again in the
// class IIN and reported again on a READ, and not leaked into an unrelated response. Without the
// teardown reset the event is stranded in the `Written` state until the next READ resets the
// selection: not advertised as pending in the response to a request that isn't a READ.
#[tokio::test]
async fn re_arms_unconfirmed_events_after_link_drop() {
    watchdog(async {
        let mut harness = unconfirmed_event_harness().await;

        let task = harness.drop_link().await;
        harness.reconnect(task);

        // advertised as pending in the class IIN before any READ
        harness.send(&from_master(&record_current_time(1))).await;
        harness
            .expect_response(
                MASTER,
                &solicited(1, false, iin1::RESTART | iin1::CLASS_1, 0),
            )
            .await;

        // and in this unrelated (empty) read, which doesn't carry it
        harness.send(&from_master(EMPTY_READ)).await;
        harness
            .expect_response(
                MASTER,
                &solicited(0, false, iin1::RESTART | iin1::CLASS_1, 0),
            )
            .await;

        // and reported again when its class is read
        harness.send(&from_master(READ_CLASS_123)).await;
        harness
            .expect_response(MASTER, &binary_event_response(iin1::RESTART))
            .await;
        harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
        harness.expect_nothing();
    })
    .await;
}

// Test for #427: an application that discards undelivered events from its disconnect handler sees
// them dropped rather than reported again. The #423 teardown reset runs before the application
// observes the disconnect, so an event that was in flight (written, awaiting CONFIRM) when the link
// dropped is back in the unselected state, and so can be discarded.
#[tokio::test]
async fn discards_unselected_events_on_demand_after_link_drop() {
    watchdog(async {
        let mut harness = unconfirmed_event_harness().await;

        let task = harness.drop_link().await;
        // what an integration would do from its disconnect handler
        let discarded = harness
            .handle
            .database
            .transaction(|db| db.discard_unselected_events(EventClasses::all()));
        assert_eq!(
            discarded,
            ClassCount {
                num_class_1: 1,
                num_class_2: 0,
                num_class_3: 0
            }
        );
        harness.reconnect(task);

        // no pending events advertised in the class IIN, and nothing reported when the class is
        // read
        harness.send(&from_master(EMPTY_READ)).await;
        harness.expect_response(MASTER, &empty_response(0, 0)).await;
        harness.send(&from_master(READ_CLASS_123)).await;
        harness.expect_response(MASTER, &empty_response(0, 0)).await;
        harness.expect_nothing();
    })
    .await;
}
