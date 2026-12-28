// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Commands through the handles: the order of a batch of DIRECT_OPERATE_NO_ACK and the input
//! behind it, writes that fail, disabling, and a command spanning frames

use crate::master::tests::harness::barrier;
use std::io::ErrorKind;

use sfio_tokio_mock_io::Event;
use tokio::time::Instant;

use crate::app::{BufferSize, FunctionCode};
use crate::link::LinkErrorMode;
use crate::master::promise::Promise;
use crate::master::tests::harness::link::{
    LinkHarness, OUTSTATION, fragment, master_config, request_segment, segment,
};
use crate::master::tests::harness::requests::{
    command_response, crob, forty_crobs, forty_crobs_request, latch_on_3_request, response,
    unsol_confirm, unsol_with_data,
};
use crate::master::tests::harness::{AssocInfoEvent, ReadEvent, TestApp, ended_by};
use crate::master::{CommandMode, TaskErrorKind, TaskType};
use crate::util::lifecycle::{RunError, StopReason};
use crate::util::test_support::{MAX_APP_BYTES_PER_FRAME, user_data, watchdog};
use dnp3_core::driver::{EndReason, IoFault};
use dnp3_core::master::UserRequest;

const NO_ACK: FunctionCode = FunctionCode::DirectOperateNoResponse;

// catches a driver that lets time pass while it writes a batch of commands that wait for no
// response, and one that loses a command of the batch, or the unsolicited response that is
// already readable when the batch starts, by reading between tasks that end without waiting.
// Where the confirmation falls among the commands is the driver's choice, so it isn't pinned.
// On the Tokio driver, since its reads and writes and their timing are what this checks
#[tokio::test(start_paused = true)]
async fn an_unsolicited_response_readable_as_a_queued_batch_starts_is_confirmed_beside_it() {
    watchdog(async {
        let app = TestApp::new();
        let read_events = app.read_events();
        let mut harness = LinkHarness::create(master_config(), LinkErrorMode::Discard, app).await;
        let association = harness.association.clone();
        let blocker = tokio::spawn(async move {
            association
                .operate(CommandMode::DirectOperate, crob())
                .await
        });
        harness
            .expect_request(0, &latch_on_3_request(FunctionCode::DirectOperate, 0))
            .await;

        let mut batch = Vec::new();
        for _ in 0..3 {
            let (promise, rx) = Promise::one_shot();
            harness
                .association
                .send_request(UserRequest::operate_no_ack(crob(), promise))
                .await
                .unwrap();
            batch.push(rx);
        }
        barrier(&mut harness.master).await;

        let released = Instant::now();
        harness.io.read(&fragment(OUTSTATION, &command_response(0)));
        let unsolicited = unsol_with_data(0, 42, false);
        harness.io.read(&fragment(OUTSTATION, &unsolicited));

        // the three commands in order, and the confirmation among them
        let mut sent = Vec::new();
        while sent.len() < 4 {
            if let Event::Write(frame) = harness.io.next_event().await {
                sent.push(user_data(&frame).unwrap().1);
            }
        }
        let confirm = unsol_confirm(0);
        let commands: Vec<&Vec<u8>> = sent.iter().filter(|data| **data != confirm).collect();
        let expected = [1, 2, 3].map(|seq| latch_on_3_request(NO_ACK, seq));
        assert_eq!(commands, expected.iter().collect::<Vec<_>>());
        assert!(sent.contains(&confirm));
        for mut rx in batch {
            assert_eq!(rx.try_recv(), Ok(Ok(())));
        }
        assert_eq!(blocker.await.unwrap(), Ok(()));
        assert_eq!(Instant::now(), released);
        assert_eq!(read_events.count(ReadEvent::AnalogInput), 1);
    })
    .await;
}

// catches a DIRECT_OPERATE_NO_ACK reported as written when its write fails, and a failed write
// that doesn't end the session with its error. On the Tokio driver, which does the write
#[tokio::test(start_paused = true)]
async fn operate_no_ack_fails_if_the_write_fails() {
    watchdog(async {
        let (mut harness, mut info) = LinkHarness::reporting().await;

        harness.io.write_error(ErrorKind::BrokenPipe);
        let result = harness.association.operate_no_ack(crob()).await;
        let err = IoFault::from(ErrorKind::BrokenPipe);
        assert_eq!(result, Err(ended_by(EndReason::Io(err))));

        assert_eq!(
            harness.session.await.unwrap().0,
            RunError::Io(ErrorKind::BrokenPipe.into())
        );
        assert_eq!(
            info.pop(),
            [
                AssocInfoEvent::TaskStart(TaskType::Command, NO_ACK, 0),
                AssocInfoEvent::TaskFailure(TaskType::Command, ended_by(EndReason::Io(err))),
            ]
        );
    })
    .await;
}

// catches a driver that ends the session on disable with another reason than it fails the task in
// progress with, so the queued DIRECT_OPERATE_NO_ACK fails differently, and one that drops or
// defers a request made while the master is disabled instead of refusing it. On the Tokio driver,
// which takes the disable and the request from the handles
#[tokio::test(start_paused = true)]
async fn disabling_fails_the_queued_operate_no_ack_and_one_made_while_disabled_is_refused() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let association = harness.association.clone();
        let blocker = tokio::spawn(async move {
            association
                .operate(CommandMode::DirectOperate, crob())
                .await
        });
        harness
            .expect_request(0, &latch_on_3_request(FunctionCode::DirectOperate, 0))
            .await;
        let (promise, mut no_ack) = Promise::one_shot();
        harness
            .association
            .send_request(UserRequest::operate_no_ack(crob(), promise))
            .await
            .unwrap();
        // the master takes the request before the disable stops it: a request still in the
        // handles' queue then is refused for want of a connection
        barrier(&mut harness.master).await;

        harness.master.disable();
        assert_eq!(harness.respawn().await, RunError::Stop(StopReason::Disable));
        let disabled = ended_by(EndReason::Disabled);
        assert_eq!(no_ack.try_recv(), Ok(Err(disabled)));
        assert_eq!(blocker.await.unwrap(), Err(disabled.into()));

        let result = harness.association.operate_no_ack(crob()).await;
        assert_eq!(
            result.map_err(|err| err.kind()),
            Err(TaskErrorKind::NoConnection)
        );
    })
    .await;
}

// catches a driver that doesn't write a request spanning frames frame by frame as the core offers
// them, and a command whose request goes out in parts that don't make up the whole
#[tokio::test(start_paused = true)]
async fn a_command_spanning_frames_is_written_frame_by_frame_and_completes_on_its_response() {
    watchdog(async {
        let config = master_config().tx_buffer_size(BufferSize::default());
        let mut harness = LinkHarness::create(config, LinkErrorMode::Discard, TestApp::new()).await;
        let association = harness.association.clone();
        let command = tokio::spawn(async move {
            association
                .operate(CommandMode::DirectOperate, forty_crobs())
                .await
        });

        let mut request = Vec::new();
        for (fir, fin, seq) in [(true, false, 0), (false, false, 1), (false, true, 2)] {
            let frame = harness.pop_write().await;
            let (_, data) = user_data(&frame).unwrap();
            assert_eq!(frame, request_segment(OUTSTATION, fir, fin, seq, &data));
            request.extend(data);
        }
        assert_eq!(request, forty_crobs_request(FunctionCode::DirectOperate));

        let response = response(
            0xC0,
            [0, 0],
            &forty_crobs_request(FunctionCode::DirectOperate)[2..],
        );
        let (blocks, rest) = response.as_chunks::<MAX_APP_BYTES_PER_FRAME>();
        let segments: Vec<&[u8]> = blocks
            .iter()
            .map(|x| x.as_slice())
            .chain((!rest.is_empty()).then_some(rest))
            .collect();
        let last = segments.len().checked_sub(1).unwrap();
        for (i, data) in segments.iter().enumerate() {
            let seq = u8::try_from(i).unwrap();
            harness
                .read(&segment(OUTSTATION, i == 0, i == last, seq, data))
                .await;
        }
        assert_eq!(command.await.unwrap(), Ok(()));
    })
    .await;
}
