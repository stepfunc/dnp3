// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Commands, and DIRECT_OPERATE_NO_ACK above all: it completes once it's written, holds up nothing
//! queued behind it, and fails as other tasks do

use std::io::ErrorKind;

use scursor::WriteCursor;
use sfio_tokio_mock_io::Event;
use tokio::time::Instant;

use crate::app::control::{ControlCode, Group12Var1, Group41Var1, OpType, TripCloseCode};
use crate::app::format::write::start_response;
use crate::app::{BufferSize, ControlField, FunctionCode, Iin, ResponseFunction, Sequence};
use crate::link::constant::MAX_APP_BYTES_PER_FRAME;
use crate::link::test_data;
use crate::link::LinkErrorMode;
use crate::master::association::AssociationConfig;
use crate::master::error::{BadEncoding, TaskErrorDetail};
use crate::master::messages::RequestMsg;
use crate::master::promise::Promise;
use crate::master::session::core_harness::{create_association, MasterHarness};
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::link::{
    fragment, master_config, request_segment, segment, LinkHarness, OUTSTATION,
};
use crate::master::tests::harness::requests::{
    class_0, class_0_request, empty_response, latch_on_3_request, unsol_confirm, unsol_with_data,
};
use crate::master::tests::harness::{barrier, AssocInfoEvent, ReadEvent, TestApp};
use crate::master::{
    CommandBuilder, CommandError, CommandHeaders, CommandMode, CommandSupport, TaskType,
};
use crate::util::chunks;
use crate::util::end::{EndReason, IoFault};
use crate::util::lifecycle::{RunError, StopReason};
use crate::util::test_support::watchdog;

const NO_ACK: FunctionCode = FunctionCode::DirectOperateNoResponse;

/// A CROB that latches output 3 on
fn crob() -> CommandHeaders {
    CommandBuilder::single_header_u16(Group12Var1::from_op_type(OpType::LatchOn), 3)
}

/// The response that echoes [`crob`]
fn command_response(seq: u8) -> Vec<u8> {
    echo(seq, crob())
}

/// The response with sequence `seq` that echoes `headers`
fn echo(seq: u8, headers: CommandHeaders) -> Vec<u8> {
    let mut buffer = [0; 1024];
    let mut cursor = WriteCursor::new(&mut buffer);
    let mut writer = start_response(
        ControlField::response(Sequence::new(seq), true, true, false),
        ResponseFunction::Response,
        Iin::default(),
        &mut cursor,
    )
    .unwrap();
    headers.write(&mut writer).unwrap();
    cursor.written().to_vec()
}

fn quiet_association() -> MasterHarness {
    create_association(AssociationConfig::quiet())
}

/// Start a DIRECT_OPERATE whose response is held back, so that later requests queue behind it
fn start_blocker(harness: &mut MasterHarness) -> Slot<Result<(), CommandError>> {
    let blocker = harness.operate(CommandMode::DirectOperate, crob());
    harness.expect_write(&latch_on_3_request(FunctionCode::DirectOperate, 0));
    blocker
}

/// Operate [`crob`] without acknowledgement, expecting it written with `seq` and complete at once
fn operate_no_ack(harness: &mut MasterHarness, seq: u8) {
    let result = harness.operate_no_ack(crob());
    harness.expect_write(&latch_on_3_request(NO_ACK, seq));
    assert_eq!(result.take(), Some(Ok(())));
}

// catches DIRECT_OPERATE_NO_ACK written with another function code, or completed only by a
// response or a timeout: the test clock never moves
#[test]
fn operate_no_ack_sends_function_code_6_and_completes_once_written() {
    let mut harness = quiet_association();
    assert_eq!(&latch_on_3_request(NO_ACK, 0)[..2], &[0xC0, 0x06]);

    operate_no_ack(&mut harness, 0);

    assert_eq!(
        harness.assoc_events.pop(),
        [
            AssocInfoEvent::TaskStart(TaskType::Command, NO_ACK, Sequence::new(0)),
            AssocInfoEvent::TaskSuccess(TaskType::Command, NO_ACK, Sequence::new(0)),
        ]
    );
}

// catches a DIRECT_OPERATE_NO_ACK that holds up the next task, read or command, as if it waited
// for a response: the next request would need the clock to move
#[test]
fn operate_no_ack_does_not_delay_the_next_task() {
    let mut harness = quiet_association();

    operate_no_ack(&mut harness, 0);
    let read = harness.read(class_0());
    harness.expect_write_and_respond(
        &class_0_request(Sequence::new(1)),
        &empty_response(Sequence::new(1)),
    );
    assert_eq!(read.take(), Some(Ok(())));

    operate_no_ack(&mut harness, 2);
    let operate = harness.operate(CommandMode::DirectOperate, crob());
    harness.expect_write_and_respond(
        &latch_on_3_request(FunctionCode::DirectOperate, 3),
        &command_response(3),
    );
    assert_eq!(operate.take(), Some(Ok(())));
}

// catches tasks queued behind a DIRECT_OPERATE_NO_ACK that wait for it, and a read completed by a
// response with the DIRECT_OPERATE_NO_ACK's sequence
#[test]
fn queued_tasks_run_back_to_back_after_operate_no_ack_and_ignore_its_sequence() {
    let mut harness = quiet_association();
    let blocker = start_blocker(&mut harness);
    let no_ack = harness.operate_no_ack(crob());
    let read = harness.read(class_0());
    harness.expect_nothing_sent();

    harness.process_response(&command_response(0));
    assert_eq!(blocker.take(), Some(Ok(())));
    harness.expect_write(&latch_on_3_request(NO_ACK, 1));
    harness.expect_write(&class_0_request(Sequence::new(2)));
    assert_eq!(no_ack.take(), Some(Ok(())));

    harness.process_response(&empty_response(Sequence::new(1)));
    assert_eq!(read.take(), None);
    harness.process_response(&empty_response(Sequence::new(2)));
    assert_eq!(read.take(), Some(Ok(())));
}

// catches a queue that takes more requests than its limit, or that fails the request it holds
// when it refuses another
#[test]
fn requests_beyond_the_queue_limit_fail_with_too_many_requests() {
    let config = AssociationConfig {
        max_queued_user_requests: 1,
        ..AssociationConfig::quiet()
    };
    let mut harness = create_association(config);
    let blocker = start_blocker(&mut harness);

    let queued = harness.operate_no_ack(crob());
    let rejected = harness.operate_no_ack(crob());
    assert_eq!(
        rejected.take(),
        Some(Err(TaskErrorDetail::TooManyRequests.into()))
    );
    assert_eq!(queued.take(), None);

    harness.process_response(&command_response(0));
    assert_eq!(blocker.take(), Some(Ok(())));
    harness.expect_write(&latch_on_3_request(NO_ACK, 1));
    assert_eq!(queued.take(), Some(Ok(())));
}

// catches a response to a DIRECT_OPERATE_NO_ACK, which arrives with no task waiting, taken for a
// task's response or changing the sequence of the next request
#[test]
fn response_to_operate_no_ack_while_idle_is_ignored() {
    let mut harness = quiet_association();
    operate_no_ack(&mut harness, 0);
    harness.assoc_events.pop();

    harness.process_response(&empty_response(Sequence::new(0)));
    harness.expect_nothing_sent();
    assert_eq!(harness.assoc_events.pop(), []);

    operate_no_ack(&mut harness, 1);
}

// catches a DIRECT_OPERATE_NO_ACK too large for the transmit buffer that is reported as anything
// but a write error, or that writes part of itself
#[test]
fn operate_no_ack_fails_if_the_request_does_not_fit() {
    let mut harness = quiet_association();

    // more CROBs than fit in the minimum transmit buffer
    let mut builder = CommandBuilder::new();
    for index in 0..u16::try_from(BufferSize::<249, 2048>::min().value()).unwrap() {
        builder.add_u16(Group12Var1::from_op_type(OpType::LatchOn), index);
    }

    let result = harness.operate_no_ack(builder.build());
    assert_eq!(result.take(), Some(Err(TaskErrorDetail::WriteError.into())));
    harness.expect_nothing_sent();
    assert_eq!(
        harness.assoc_events.pop(),
        [
            AssocInfoEvent::TaskStart(TaskType::Command, NO_ACK, Sequence::new(0)),
            AssocInfoEvent::TaskFailure(TaskType::Command, TaskErrorDetail::WriteError.into()),
        ]
    );
}

// catches a session end that leaves a queued DIRECT_OPERATE_NO_ACK unanswered, fails it with
// another reason or leaves it queued for the next session, and a request made between sessions
// that is queued instead of refused
#[test]
fn queued_operate_no_ack_fails_when_the_session_ends_and_one_made_after_is_refused() {
    let mut harness = quiet_association();
    let blocker = start_blocker(&mut harness);
    let no_ack = harness.operate_no_ack(crob());

    harness.end_session(EndReason::Disabled);
    assert_eq!(no_ack.take(), Some(Err(TaskErrorDetail::Disabled.into())));
    assert_eq!(blocker.take(), Some(Err(TaskErrorDetail::Disabled.into())));

    let refused = harness.operate_no_ack(crob());
    assert_eq!(
        refused.take(),
        Some(Err(TaskErrorDetail::NoConnection.into()))
    );
    harness.expect_nothing_sent();
}

/// Codes whose fields encode to a byte that parses back to a different `ControlCode`
fn non_canonical_codes() -> [ControlCode; 3] {
    [
        // encodes as PULSE_ON
        ControlCode::from_op_type(OpType::Unknown(0x11)),
        // encodes as CLOSE + PULSE_ON
        ControlCode::from_tcc_and_op_type(TripCloseCode::Unknown(5), OpType::PulseOn),
        // encodes as PULSE_ON, which parses back as the named variant
        ControlCode::from_op_type(OpType::Unknown(1)),
    ]
}

/// Requests that carry `bad` alone, after a valid command in the same header, or in a later
/// header, with both index widths
fn requests_containing(bad: ControlCode) -> [CommandHeaders; 7] {
    let good = Group12Var1::from_op_type(OpType::LatchOn);
    let bad = Group12Var1::from_code(bad);

    let same_header_u8 = {
        let mut builder = CommandBuilder::new();
        builder.add_u8(good, 1);
        builder.add_u8(bad, 2);
        builder.build()
    };
    let same_header_u16 = {
        let mut builder = CommandBuilder::new();
        builder.add_u16(good, 1);
        builder.add_u16(bad, 2);
        builder.build()
    };
    let later_header_u8 = {
        let mut builder = CommandBuilder::new();
        builder.add_u8(good, 1);
        builder.finish_header();
        builder.add_u8(bad, 2);
        builder.build()
    };
    let later_header_u16 = {
        let mut builder = CommandBuilder::new();
        builder.add_u16(good, 1);
        builder.finish_header();
        builder.add_u16(bad, 2);
        builder.build()
    };
    let after_analog_header = {
        let mut builder = CommandBuilder::new();
        builder.add_u16(Group41Var1::new(7), 1);
        builder.add_u8(bad, 2);
        builder.build()
    };

    [
        CommandBuilder::single_header_u8(bad, 3),
        CommandBuilder::single_header_u16(bad, 3),
        same_header_u8,
        same_header_u16,
        later_header_u8,
        later_header_u16,
        after_analog_header,
    ]
}

// catches a command whose control code doesn't survive encoding, in any header of any command
// mode, that is sent instead of rejected
#[test]
fn non_canonical_control_codes_are_rejected_before_anything_is_sent() {
    let mut harness = quiet_association();

    for code in non_canonical_codes() {
        let expected: TaskErrorDetail = BadEncoding::ControlCode(code).into();

        for mode in [CommandMode::DirectOperate, CommandMode::SelectBeforeOperate] {
            for headers in requests_containing(code) {
                let result = harness.operate(mode, headers);
                assert_eq!(result.take(), Some(Err(expected.into())));
                harness.expect_nothing_sent();
            }
        }

        for headers in requests_containing(code) {
            let result = harness.operate_no_ack(headers);
            assert_eq!(result.take(), Some(Err(expected.into())));
            harness.expect_nothing_sent();
        }
    }
}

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
        let unsolicited = unsol_with_data(Sequence::new(0), 42, false);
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
        harness
            .expect_request(4, &unsol_confirm(Sequence::new(0)))
            .await;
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
        assert_eq!(result, Err(TaskErrorDetail::Io(err).into()));

        assert_eq!(harness.session.await.unwrap().0, RunError::Io(err));
        assert_eq!(
            info.pop(),
            [
                AssocInfoEvent::TaskStart(TaskType::Command, NO_ACK, Sequence::new(0)),
                AssocInfoEvent::TaskFailure(TaskType::Command, TaskErrorDetail::Io(err).into()),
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
        assert_eq!(no_ack.try_recv(), Ok(Err(TaskErrorDetail::Disabled.into())));
        assert_eq!(
            blocker.await.unwrap(),
            Err(TaskErrorDetail::Disabled.into())
        );

        let refused = harness.association.operate_no_ack(crob()).await;
        assert_eq!(refused, Err(TaskErrorDetail::NoConnection.into()));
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
            let (_, data) = test_data::user_data(&frame).unwrap();
            assert_eq!(frame, request_segment(OUTSTATION, fir, fin, seq, &data));
            request.extend(data);
        }
        assert_eq!(request, forty_crobs_request());

        let response = echo(0, forty_crobs());
        let segments: Vec<&[u8]> = chunks::<_, MAX_APP_BYTES_PER_FRAME>(&response).collect();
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
