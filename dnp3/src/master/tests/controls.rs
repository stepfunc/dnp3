// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Commands through the handles: the order of a batch of DIRECT_OPERATE_NO_ACK and the input
//! behind it, writes that fail, disabling, and a command spanning frames

use crate::master::tests::harness::barrier;
use dnp3_core::master::CommandSupport;
use std::io::ErrorKind;

use sfio_tokio_mock_io::Event;
use tokio::time::Instant;

use crate::app::control::{Group12Var1, OpType};
use crate::app::{BufferSize, FunctionCode};
use crate::link::LinkErrorMode;
use crate::master::messages::RequestMsg;
use crate::master::promise::Promise;
use crate::master::tests::harness::link::{
    fragment, master_config, request_segment, segment, LinkHarness, OUTSTATION,
};
use crate::master::tests::harness::requests::{
    command_response, crob, latch_on_3_request, response, unsol_confirm, unsol_with_data,
};
use crate::master::tests::harness::{ended_by, AssocInfoEvent, ReadEvent, TestApp};
use crate::master::{CommandBuilder, CommandHeaders, CommandMode, TaskType};
use crate::util::lifecycle::{RunError, StopReason};
use crate::util::test_support::{user_data, watchdog};
use dnp3_core::driver::{EndReason, IoFault};

const NO_ACK: FunctionCode = FunctionCode::DirectOperateNoResponse;

/// The most application data a link frame carries, after its transport header
const MAX_APP_BYTES_PER_FRAME: usize = 249;

// catches a driver that reads input between tasks that end without waiting for any, which would
// take the unsolicited response, already readable when the first DIRECT_OPERATE_NO_ACK of the batch
// starts, in the middle of the batch, and one that lets time pass while it writes the batch. On the
// Tokio driver, since the order of its reads and writes and their timing are what this checks
#[tokio::test(start_paused = true)]
async fn unsolicited_response_already_readable_is_processed_after_a_queued_batch_drains() {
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
                .send_request(RequestMsg::OperateNoAck(crob(), promise))
                .await
                .unwrap();
            batch.push(rx);
        }
        barrier(&mut harness.master).await;

        let released = Instant::now();
        harness.io.read(&fragment(OUTSTATION, &command_response(0)));
        let unsolicited = unsol_with_data(0, 42, false);
        harness.io.read(&fragment(OUTSTATION, &unsolicited));

        assert_eq!(harness.io.next_event().await, Event::Read);
        for seq in 1..=3 {
            harness
                .expect_request(seq, &latch_on_3_request(NO_ACK, seq))
                .await;
        }
        for mut rx in batch {
            assert_eq!(rx.try_recv(), Ok(Ok(())));
        }
        assert_eq!(blocker.await.unwrap(), Ok(()));
        assert_eq!(Instant::now(), released);

        assert_eq!(harness.io.next_event().await, Event::Read);
        harness.expect_request(4, &unsol_confirm(0)).await;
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

        assert_eq!(harness.session.await.unwrap().0, RunError::Io(err));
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
            .send_request(RequestMsg::OperateNoAck(crob(), promise))
            .await
            .unwrap();

        harness.master.disable().await.unwrap();
        assert_eq!(harness.respawn().await, RunError::Stop(StopReason::Disable));
        let disabled = ended_by(EndReason::Disabled);
        assert_eq!(no_ack.try_recv(), Ok(Err(disabled)));
        assert_eq!(blocker.await.unwrap(), Err(disabled.into()));

        let refused = harness.association.operate_no_ack(crob()).await;
        assert_eq!(refused, Err(ended_by(EndReason::Disconnected)));
    })
    .await;
}

// catches a driver that doesn't write a request spanning frames frame by frame as the core offers
// them, such as one whose write progress carries over from one frame to the next, and a command
// whose request goes out in parts that don't make up the whole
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
        assert_eq!(request, forty_crobs_request());

        let response = response(0xC0, [0, 0], &forty_crobs_request()[2..]);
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

/// 40 CROBs, whose 527-byte DIRECT_OPERATE takes three frames
fn forty_crobs() -> CommandHeaders {
    let mut builder = CommandBuilder::new();
    for index in 0..40 {
        builder.add_u16(Group12Var1::from_op_type(OpType::LatchOn), index);
    }
    builder.build()
}

/// The DIRECT_OPERATE of [`forty_crobs`] with sequence 0: a g12v1 header with a two-byte count of
/// 40, then each CROB with its two-byte index, latching on once for 1000 ms on and 1000 ms off
fn forty_crobs_request() -> Vec<u8> {
    // FIR, FIN and sequence 0, DIRECT_OPERATE
    let mut request = vec![0xC0, 0x05, 12, 1, 0x28, 40, 0];
    for index in 0..40 {
        request.extend([index, 0]);
        request.extend([0x03, 1, 0xE8, 0x03, 0, 0, 0xE8, 0x03, 0, 0, 0x00]);
    }
    request
}
