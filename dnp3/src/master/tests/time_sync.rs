// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Time syncs through the handle, and automatic ones that keep failing while handles make requests

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sfio_tokio_mock_io::Event;

use crate::app::{Period, RetryStrategy, Timestamp};
use crate::decode::DecodeLevel;
use crate::link::LinkErrorMode;
use crate::master::session::task::MasterRunner;
use crate::master::tests::harness::link::{
    endpoint, fragment, LinkHarness, MASTER, OTHER, OUTSTATION,
};
use crate::master::tests::harness::requests::{delay_measure, response};
use crate::master::{
    MasterApplication, MasterChannel, MasterChannelConfig, MasterConfig, NoReader, ReadHandler,
    TaskError, TaskType, TimeSyncProcedure,
};
use crate::phys::PhysLayer;
use crate::util::channel::DEFAULT_QUEUE_SIZE;
use crate::util::lifecycle::{RunError, StopReason};
use crate::util::test_support::{quiet, watchdog};

// catches a time sync requested through an association's handle that the handle or the driver
// passes on with another procedure: the non-LAN one would start with RECORD_CURRENT_TIME instead
// of DELAY_MEASURE. On the Tokio driver, which takes the request from the handle
#[tokio::test(start_paused = true)]
async fn user_time_sync_through_the_handle_uses_the_requested_procedure() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let association = harness.association.clone();
        let _sync = tokio::spawn(async move {
            association
                .synchronize_time(TimeSyncProcedure::NonLan)
                .await
        });
        harness.expect_request(0, &delay_measure(0)).await;
    })
    .await;
}

// catches a master whose tasks can keep failing without a wait between them, or a session that
// takes no handle request at a wait that is over as it begins: two associations whose time syncs
// keep failing to start, each due again by the time the other's failure is handled, would never
// let a request in. On the Tokio driver, which takes the requests, with a real clock, since the
// callbacks block, and the session never yields its thread while they do
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn time_syncs_that_keep_failing_to_start_do_not_hold_up_handle_requests() {
    watchdog(async {
        let retry = Period::from_millis(1);
        let config = quiet()
            .auto_time_sync(Some(TimeSyncProcedure::Lan))
            .auto_tasks_retry_strategy(RetryStrategy::new(retry, retry));
        let channel_config = MasterChannelConfig::new(MasterConfig::new(endpoint(MASTER)))
            .decode_level(DecodeLevel::nothing());
        let receive = LinkErrorMode::Discard;
        let (master, rx) = MasterChannel::create(DEFAULT_QUEUE_SIZE);
        master.enable();
        let mut task = MasterRunner::new(receive, channel_config, rx);
        let (io, mut io_handle) = sfio_tokio_mock_io::mock();
        let mut io = PhysLayer::mock(io);
        let run = tokio::spawn(async move { task.run(&mut io, None).await });

        // the failures are handled at once until both associations' time syncs fail
        let slow = Arc::new(AtomicBool::new(false));
        let (failed, failures) = std::sync::mpsc::channel();
        for address in [OUTSTATION, OTHER] {
            let app = SlowFailures {
                address,
                slow: slow.clone(),
                failed: failed.clone(),
            };
            master
                .add_association(endpoint(address), config, app)
                .await
                .unwrap();
        }
        // each outstation reports that it needs the time, in an unsolicited response without CON
        for address in [OUTSTATION, OTHER] {
            io_handle.read(&fragment(address, &response(0xD0, [0x10, 0x00], &[])));
            assert_eq!(io_handle.next_event().await, Event::Read);
        }
        // the session never yields while the failures are slow, so the runtime's timers may not
        // fire: this task blocks to wait, on another worker than the session
        tokio::task::block_in_place(|| {
            wait_for_failures(&failures, false);
            // from now on each failure takes longer than the retry, and both keep failing
            slow.store(true, Ordering::SeqCst);
            wait_for_failures(&failures, true);
        });

        let reply = tokio::time::timeout(Duration::from_secs(5), master.get_decode_level()).await;
        // a session that never took the request can wait again, and see the shutdown
        slow.store(false, Ordering::SeqCst);
        master.shutdown();
        assert_eq!(reply.ok(), Some(Ok(DecodeLevel::nothing())));
        assert_eq!(run.await.unwrap(), RunError::Stop(StopReason::Shutdown));
    })
    .await;
}

/// How long a [`SlowFailures`] application takes to handle a failure, longer than the retry of
/// the tests that use it
const SLOW_FAILURE: Duration = Duration::from_millis(2);

/// An application without the time of the association with `address`, which reports each
/// failure of its tasks once it has handled it, and whether it handled it slowly: blocking for
/// [`SLOW_FAILURE`] of real time, which it does while `slow` is set
struct SlowFailures {
    address: u16,
    slow: Arc<AtomicBool>,
    failed: std::sync::mpsc::Sender<(u16, bool)>,
}

impl ReadHandler for SlowFailures {}

impl MasterApplication for SlowFailures {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn current_time(&self, _clock_time: Option<Timestamp>) -> Option<Timestamp> {
        None
    }

    fn on_task_fail(&mut self, _task_type: TaskType, _error: TaskError) {
        let slow = self.slow.load(Ordering::SeqCst);
        if slow {
            std::thread::sleep(SLOW_FAILURE);
        }
        // the test may have stopped listening
        self.failed.send((self.address, slow)).unwrap_or(());
    }
}

/// Block until both associations reported a failure handled slowly if `slow`, or quickly if not,
/// failing with the ones that didn't within a few seconds
fn wait_for_failures(failures: &std::sync::mpsc::Receiver<(u16, bool)>, slow: bool) {
    let deadline = Instant::now().checked_add(Duration::from_secs(10)).unwrap();
    let mut pending = vec![OUTSTATION, OTHER];
    while !pending.is_empty() {
        let left = deadline.saturating_duration_since(Instant::now());
        match failures.recv_timeout(left) {
            Ok((address, was_slow)) if was_slow == slow => pending.retain(|x| *x != address),
            Ok(_) => {}
            Err(_) => panic!("no failure handled with slow = {slow} from {pending:?}"),
        }
    }
}
