// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::pin::pin;
use std::time::Duration;

use dnp3_core::driver::EndReason;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

use crate::link::{EndpointAddress, LinkErrorMode};
use crate::master::promise::Promise;
use crate::master::session::task::MasterRunner;
use crate::master::tests::harness::call_task;
use crate::master::{
    AssociationHandle, MasterChannel, MasterChannelConfig, MasterConfig, PollErrorKind,
    TaskErrorKind,
};
use crate::phys::PhysLayer;
use crate::session::connection::{run_connection, Connection, OpenError};
use crate::session::{wait_for_retry, SessionSettings};
use crate::util::lifecycle::StopReason;
use crate::util::test_support::{watchdog, NullHandler};
use dnp3_core::master::UserRequest;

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

// catches a wait that takes the next message before it looks for a stop: the request behind the one
// whose callback shuts the channel down would be refused as one made between connections, instead
// of failing with the shutdown
#[tokio::test(start_paused = true)]
async fn a_shutdown_made_by_a_refused_request_fails_the_request_behind_it() {
    watchdog(async {
        let (channel, mut session) = master();
        let address = EndpointAddress::try_new(1024).unwrap();
        let association = AssociationHandle::new(address, channel.clone());
        let shut_down = Promise::callback(move |_| channel.shutdown());
        let (behind, result) = Promise::one_shot();
        for promise in [shut_down, behind] {
            let request = UserRequest::check_link_status(promise);
            association.send_request(request).await.unwrap();
        }

        let wait = wait_for_retry(&mut session, Duration::from_secs(60)).await;
        assert_eq!(wait, Err(StopReason::Shutdown));
        session.finish().await;
        let result = result.await.unwrap();
        assert_eq!(
            result.map_err(|err| err.kind()),
            Err(TaskErrorKind::Shutdown)
        );
    })
    .await;
}

/// A connection that never opens, whose channel is disabled as soon as its task looks at the
/// session and finds itself allowed to run: after it was admitted, and before it has attempted
/// anything. It reports what would reach a listener
struct DisabledOnceAdmitted {
    session: MasterRunner<NullHandler>,
    /// taken to disable the channel, once
    channel: Option<MasterChannel<NullHandler>>,
    events: UnboundedSender<&'static str>,
}

impl Connection for DisabledOnceAdmitted {
    type Role = MasterRunner<NullHandler>;
    type Peer = ();

    fn session(&mut self) -> &mut Self::Role {
        if self.session.run_state().stop().is_none() {
            if let Some(channel) = self.channel.take() {
                channel.disable();
            }
        }
        &mut self.session
    }

    async fn disabled(&mut self) {
        self.events.send("disabled").unwrap();
    }

    async fn open(&mut self) -> Result<(PhysLayer, (), SessionSettings), OpenError> {
        self.events.send("open").unwrap();
        Err(OpenError::Retry(Duration::from_secs(60)))
    }

    async fn failed(&mut self, _: (), _: EndReason) -> Duration {
        panic!("no session runs")
    }
}

// catches a channel that reports the disable it finds when it first looks after being allowed
// to run: nothing was attempted, so the listener would hear `Disabled` twice with nothing between
#[tokio::test(start_paused = true)]
async fn a_disable_made_before_anything_is_attempted_is_not_reported_again() {
    watchdog(async {
        let (channel, session) = disabled_master();
        let (events, mut seen) = unbounded_channel();
        let mut connection = DisabledOnceAdmitted {
            session,
            channel: Some(channel.clone()),
            events,
        };
        let script = async {
            assert_eq!(seen.recv().await, Some("disabled"));
            // the task is allowed to run, and finds the channel disabled when it looks
            channel.enable();
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert_eq!(seen.try_recv(), Err(TryRecvError::Empty));

            channel.enable();
            assert_eq!(seen.recv().await, Some("open"));
        };
        tokio::select! {
            biased;
            () = script => {}
            () = run_connection(&mut connection) => panic!("the channel shut down"),
        }
    })
    .await;
}
