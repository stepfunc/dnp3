// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What a hard link drop does to the events a READ sent and the master didn't confirm, which the
//! Tokio driver's teardown decides

use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::decode::DecodeLevel;
use crate::outstation::database::{Add, BinaryInputConfig, EventClass, Update, UpdateOptions};
use crate::outstation::ClassCount;
use crate::util::test_support::watchdog;
use dnp3_core::app::EventClasses;

use super::harness::*;

/// RECORD_CURRENT_TIME with sequence 1, and the response with the restart and class 1 IIN to it
const RECORD_CURRENT_TIME_SEQ_1: &[u8] = &[0xC1, 0x18];
const CLASS_1_RESPONSE_SEQ_1: &[u8] = &[0xC1, 0x81, 0x82, 0x00];
/// a response with the restart and class 1 IIN to a READ with sequence 0
const CLASS_1_RESPONSE_SEQ_0: &[u8] = &[0xC0, 0x81, 0x82, 0x00];

/// An outstation on the Tokio driver whose READ sent binary input 0's event, which the master
/// hasn't confirmed
async fn unconfirmed_event_harness() -> LinkHarness {
    let mut harness = LinkHarness::new(config(), DecodeLevel::nothing());
    harness.handle.transaction(|db| {
        db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
        db.update(
            0,
            &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
    });
    harness.send(&from_master(READ_CLASS_123)).await;
    harness.expect_response(BINARY_0_EVENT_RESPONSE_SEQ_0).await;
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
        harness.send(&from_master(RECORD_CURRENT_TIME_SEQ_1)).await;
        harness.expect_response(CLASS_1_RESPONSE_SEQ_1).await;

        // and in this unrelated (empty) read, which doesn't carry it
        harness.send(&from_master(EMPTY_READ)).await;
        harness.expect_response(CLASS_1_RESPONSE_SEQ_0).await;

        // and reported again when its class is read
        harness.send(&from_master(READ_CLASS_123)).await;
        harness.expect_response(BINARY_0_EVENT_RESPONSE_SEQ_0).await;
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
        harness.expect_response(EMPTY_RESPONSE_SEQ_0).await;
        harness.send(&from_master(READ_CLASS_123)).await;
        harness.expect_response(EMPTY_RESPONSE_SEQ_0).await;
        harness.expect_nothing();
    })
    .await;
}
