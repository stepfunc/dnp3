// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A restart requested through the handle

use std::time::Duration;

use crate::master::tests::harness::link::{fragment, LinkHarness, OUTSTATION};
use crate::master::tests::harness::requests::response;
use crate::util::test_support::watchdog;

// catches a WARM_RESTART requested through the handle that is sent as a COLD_RESTART, or whose
// delay is read as seconds. On the Tokio driver, since the handle and the driver choose the
// request the core makes
#[tokio::test(start_paused = true)]
async fn warm_restart_through_the_handle_is_a_warm_restart() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let association = harness.association.clone();
        let restart = tokio::spawn(async move { association.warm_restart().await });

        harness.expect_request(0, &[0xC0, 0x0E]).await;
        // g52v2 with a count of one: 2 milliseconds
        let delay = response(0xC0, [0, 0], &[52, 2, 0x07, 1, 0x02, 0x00]);
        harness.read(&fragment(OUTSTATION, &delay)).await;
        assert_eq!(restart.await.unwrap(), Ok(Duration::from_millis(2)));
    })
    .await;
}
