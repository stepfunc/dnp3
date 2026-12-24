// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::pin::pin;
use std::time::Duration;

use crate::link::{EndpointAddress, LinkErrorMode};
use crate::master::session::task::MasterRunner;
use crate::master::tests::harness::call_task;
use crate::master::{MasterChannel, MasterChannelConfig, MasterConfig, PollErrorKind};
use crate::session::wait_for_retry;
use crate::util::lifecycle::StopReason;
use crate::util::test_support::{watchdog, NullHandler};

/// An enabled master with no associations, and the channel that controls it
fn master() -> (MasterChannel<NullHandler>, MasterRunner<NullHandler>) {
    let (channel, session) = disabled_master();
    channel.enable();
    (channel, session)
}

/// A master with no associations, disabled as every channel starts, and the channel that
/// controls it
fn disabled_master() -> (MasterChannel<NullHandler>, MasterRunner<NullHandler>) {
    let config = MasterChannelConfig::new(MasterConfig::new(EndpointAddress::try_new(1).unwrap()));
    let (channel, rx) = MasterChannel::<NullHandler>::create(&config);
    (channel, MasterRunner::new(LinkErrorMode::Close, config, rx))
}

// catches a retry wait that leaves the handles' queue unread: a call that waits for the task's
// answer would wait for the next connection
#[tokio::test(start_paused = true)]
async fn a_call_made_during_a_retry_wait_is_answered_before_it_ends() {
    watchdog(async {
        let (channel, mut session) = master();
        let started = tokio::time::Instant::now();
        let mut wait = pin!(wait_for_retry(&mut session, Duration::from_secs(60)));

        let answer = tokio::select! {
            biased;
            result = wait.as_mut() => panic!("the wait ended: {result:?}"),
            answer = call_task(&channel) => answer,
        };
        assert_eq!(answer, PollErrorKind::NoSuchAssociation);
        assert_eq!(started.elapsed(), Duration::ZERO);

        assert_eq!(wait.await, Ok(()));
        assert_eq!(started.elapsed(), Duration::from_secs(60));
    })
    .await;
}

#[tokio::test]
async fn retry_wait_accepts_a_delay_too_long_to_represent() {
    watchdog(async {
        let (channel, mut session) = master();

        let (result, ()) = tokio::join!(wait_for_retry(&mut session, Duration::MAX), async {
            channel.disable()
        });
        assert_eq!(result, Err(StopReason::Disable));
    })
    .await;
}
