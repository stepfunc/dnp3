// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::time::Duration;

use crate::decode::DecodeLevel;
use crate::outstation::OperateType;
use crate::util::test_support::watchdog;

use super::harness::*;

/// DIRECT_OPERATE of g41v2 with value 513 at index 7, and the response with the restart IIN and
/// status SUCCESS
const DIRECT_OPERATE_SEQ_0: &[u8] = &[0xC0, 0x05, 41, 2, 0x17, 0x01, 0x07, 0x01, 0x02, 0x00];
const OPERATE_RESPONSE_SEQ_0: &[u8] = &[
    0xC0, 0x81, 0x80, 0x00, 41, 2, 0x17, 0x01, 0x07, 0x01, 0x02, 0x00,
];

/// The repeat of a DIRECT_OPERATE that arrives while the application is still operating waits for
/// it, then gets the same response without operating again
///
/// This runs on the Tokio driver, since the repeat has to arrive while the operate callback is
/// suspended: the driver reads it only after writing the first response
#[tokio::test(start_paused = true)]
async fn repeated_direct_operate_during_a_slow_operate_operates_once() {
    watchdog(async {
        let mut harness = LinkHarness::new(config(), DecodeLevel::nothing());
        *harness.control_delay.lock().unwrap() = Some(Duration::from_secs(1));
        let request = from_master(DIRECT_OPERATE_SEQ_0);

        harness.send(&request).await;
        harness.io.read(&request);
        harness.expect_response(OPERATE_RESPONSE_SEQ_0).await;
        assert_eq!(
            harness.io.next_event().await,
            sfio_tokio_mock_io::Event::Read
        );
        harness.expect_response(OPERATE_RESPONSE_SEQ_0).await;

        harness.check_events(&operated(OperateType::DirectOperate));
        harness.expect_nothing();
    })
    .await;
}
