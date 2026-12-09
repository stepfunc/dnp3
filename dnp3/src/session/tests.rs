// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::time::Duration;

use crate::link::{EndpointAddress, LinkErrorMode};
use crate::master::session::task::MasterTask;
use crate::master::{MasterChannel, MasterChannelConfig, MasterConfig};
use crate::session::wait_for_retry;
use crate::util::channel::DEFAULT_QUEUE_SIZE;
use crate::util::lifecycle::{Enabled, StopReason};
use crate::util::test_support::NullHandler;

#[tokio::test]
async fn retry_wait_accepts_a_delay_too_long_to_represent() {
    let (channel, rx) = MasterChannel::<NullHandler>::create(DEFAULT_QUEUE_SIZE);
    let mut session = MasterTask::new(
        Enabled::Yes,
        LinkErrorMode::Close,
        MasterChannelConfig::new(MasterConfig::new(EndpointAddress::try_new(1).unwrap())),
        rx,
    );

    let (result, _) = tokio::join!(
        wait_for_retry(&mut session, Duration::MAX),
        channel.disable()
    );
    assert!(matches!(result, Err(StopReason::Disable)));
}
