// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::time::Duration;

use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::outstation::database::{Add, BinaryInputConfig, EventClass, Update, UpdateOptions};
use crate::outstation::OutstationChannelConfig;
use crate::util::test_support::watchdog;

use super::harness::*;

const LONG_IDLE: Duration = Duration::from_secs(4 * 60 * 60);

/// the unsolicited response with sequence 1 that carries binary input 0's event, with the restart
/// IIN
const BINARY_0_UNSOLICITED_SEQ_1: &[u8] = &[
    0xF1, 0x82, 0x80, 0x00, 0x02, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x81,
];

// catches a session owner whose own database accesses notify: each idle scan for unsolicited
// events wakes the session again at once, so paused time never advances and the watchdog fires;
// and a driver that a transaction through the handle doesn't wake, so the event is never sent.
// Both are the Tokio driver's, so this runs on it
#[tokio::test(start_paused = true)]
async fn outstation_without_keep_alive_sends_an_unsolicited_response_after_a_long_idle() {
    watchdog(async {
        let mut harness = LinkHarness::with_channel(
            OutstationChannelConfig::default().keep_alive(None),
            config().support_unsolicited(true),
        );
        harness.expect_response(NULL_UNSOLICITED_SEQ_0).await;
        harness.check_events(&[Event::EnterUnsolicitedConfirmWait(0)]);
        harness.send(&from_master(UNSOLICITED_CONFIRM_SEQ_0)).await;
        harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
        harness.send(&from_master(ENABLE_UNSOLICITED_SEQ_0)).await;
        harness.expect_response(EMPTY_RESPONSE_SEQ_0).await;

        tokio::time::sleep(LONG_IDLE).await;
        harness.expect_nothing();

        harness.handle.transaction(|db| {
            db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
            db.update(
                0,
                &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
                UpdateOptions::default(),
            );
        });
        harness.expect_response(BINARY_0_UNSOLICITED_SEQ_1).await;
        harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
    })
    .await;
}
