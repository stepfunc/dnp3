// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Commands, and DIRECT_OPERATE_NO_ACK above all: it completes once it's written, holds up nothing
//! queued behind it, and fails as other tasks do

use core::num::NonZeroU16;

use crate::master::tests::harness::AssocInfoEvent;

use scursor::WriteCursor;

use crate::app::control::{
    CommandStatus, ControlCode, Group12Var1, Group41Var1, Group41Var2, Group41Var3, Group41Var4,
    OpType, TripCloseCode,
};
use crate::app::format::write::start_response;
use crate::app::{BufferSize, ControlField, FunctionCode, Iin, ResponseFunction, Sequence};
use crate::master::association::AssociationConfig;
use crate::master::error::{BadEncoding, TaskErrorDetail};
use crate::master::session::core_harness::{create_association, MasterHarness, TestMaster};
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::{
    class_0, class_0_request, empty_response, latch_on_3_request,
};
use crate::master::{
    CommandBuilder, CommandError, CommandHeaders, CommandMode, CommandSupport, TaskType,
};
use crate::util::end::EndReason;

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

fn quiet_association() -> TestMaster {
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
    let mut master = quiet_association();
    let mut harness = master.begin();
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
    let mut master = quiet_association();
    let mut harness = master.begin();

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
    let mut master = quiet_association();
    let mut harness = master.begin();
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
        max_queued_user_requests: NonZeroU16::MIN,
        ..AssociationConfig::quiet()
    };
    let mut master = create_association(config);
    let mut harness = master.begin();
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
    let mut master = quiet_association();
    let mut harness = master.begin();
    operate_no_ack(&mut harness, 0);
    harness.assoc_events.pop();

    harness.process_response(&empty_response(Sequence::new(0)));
    harness.expect_nothing_sent();
    assert_eq!(harness.assoc_events.pop(), []);

    operate_no_ack(&mut harness, 1);
}

// catches a command too large for the transmit buffer that is reported as anything but a write
// error, that writes part of itself, or that takes a sequence or resets it: after 15 such, the next
// command would repeat the sequence and objects of the last one sent, and be taken for a repeat
#[test]
fn commands_that_do_not_fit_fail_and_take_no_sequence() {
    let mut master = quiet_association();
    let mut harness = master.begin();
    operate_no_ack(&mut harness, 0);
    harness.assoc_events.pop();

    let result = harness.operate_no_ack(too_large());
    assert_eq!(result.take(), Some(Err(TaskErrorDetail::WriteError.into())));
    let result = harness.operate(CommandMode::DirectOperate, too_large());
    assert_eq!(result.take(), Some(Err(TaskErrorDetail::WriteError.into())));
    harness.expect_nothing_sent();
    let failure =
        AssocInfoEvent::TaskFailure(TaskType::Command, TaskErrorDetail::WriteError.into());
    assert_eq!(
        harness.assoc_events.pop(),
        [
            AssocInfoEvent::TaskStart(TaskType::Command, NO_ACK, Sequence::new(1)),
            failure,
            AssocInfoEvent::TaskStart(
                TaskType::Command,
                FunctionCode::DirectOperate,
                Sequence::new(1)
            ),
            failure,
        ]
    );
    operate_no_ack(&mut harness, 1);
}

/// More CROBs than fit in the minimum transmit buffer
fn too_large() -> CommandHeaders {
    let mut builder = CommandBuilder::new();
    for index in 0..u16::try_from(<BufferSize>::MIN).unwrap() {
        builder.add_u16(Group12Var1::from_op_type(OpType::LatchOn), index);
    }
    builder.build()
}

// catches a command whose sequence is taken back when the session ends, or taken only once it's
// written: a command offered unwritten may have reached the outstation, and the same command with
// its sequence would be taken for a repeat
#[test]
fn a_command_offered_unwritten_at_session_end_keeps_its_sequence() {
    let mut master = quiet_association();
    let mut harness = master.begin();
    let command = harness.operate_no_ack_unwritten(crob());
    harness.end_session(EndReason::Disconnected);
    assert_eq!(
        command.take(),
        Some(Err(TaskErrorDetail::NoConnection.into()))
    );
    drop(harness);

    let mut harness = master.begin();
    operate_no_ack(&mut harness, 1);
}

// catches a sequence taken when a request is staged rather than when it's formatted: the OPERATE
// staged by its SELECT's response and dropped at the session's end would leave the next request a
// sequence past the one after the SELECT's
#[test]
fn an_operate_dropped_before_it_is_formatted_takes_no_sequence() {
    let mut master = quiet_association();
    let mut harness = master.begin();
    let command = harness.operate(CommandMode::SelectBeforeOperate, crob());
    harness.expect_write(&latch_on_3_request(FunctionCode::Select, 0));
    // the SELECT's echo, which stages the OPERATE
    harness.process_response_without_running(&command_response(0));
    harness.end_session(EndReason::Disconnected);
    assert_eq!(
        command.take(),
        Some(Err(TaskErrorDetail::NoConnection.into()))
    );
    drop(harness);

    let mut harness = master.begin();
    operate_no_ack(&mut harness, 1);
}

// catches a session end that leaves a queued DIRECT_OPERATE_NO_ACK unanswered, fails it with
// another reason or leaves it queued for the next session
#[test]
fn queued_operate_no_ack_fails_when_the_session_ends() {
    let mut master = quiet_association();
    let mut harness = master.begin();
    let blocker = start_blocker(&mut harness);
    let no_ack = harness.operate_no_ack(crob());

    harness.end_session(EndReason::Disabled);
    assert_eq!(no_ack.take(), Some(Err(TaskErrorDetail::Disabled.into())));
    assert_eq!(blocker.take(), Some(Err(TaskErrorDetail::Disabled.into())));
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
fn requests_containing(bad: Group12Var1) -> Vec<CommandHeaders> {
    let good = Group12Var1::from_op_type(OpType::LatchOn);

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

    vec![
        CommandBuilder::single_header_u8(bad, 3),
        CommandBuilder::single_header_u16(bad, 3),
        same_header_u8,
        same_header_u16,
        later_header_u8,
        later_header_u16,
        after_analog_header,
    ]
}

/// A request of each analog output object, with `status`
fn analog_requests_with_status(status: CommandStatus) -> [CommandHeaders; 4] {
    [
        CommandBuilder::single_header_u8(
            Group41Var1 {
                status,
                ..Group41Var1::new(7)
            },
            3,
        ),
        CommandBuilder::single_header_u8(
            Group41Var2 {
                status,
                ..Group41Var2::new(7)
            },
            3,
        ),
        CommandBuilder::single_header_u8(
            Group41Var3 {
                status,
                ..Group41Var3::new(7.0)
            },
            3,
        ),
        CommandBuilder::single_header_u8(
            Group41Var4 {
                status,
                ..Group41Var4::new(7.0)
            },
            3,
        ),
    ]
}

/// Each request `requests` makes fails with `expected` in every command mode, with nothing sent
fn check_rejected<F: Fn() -> Vec<CommandHeaders>>(
    harness: &mut MasterHarness,
    requests: F,
    expected: TaskErrorDetail,
) {
    for mode in [CommandMode::DirectOperate, CommandMode::SelectBeforeOperate] {
        for headers in requests() {
            let result = harness.operate(mode, headers);
            assert_eq!(result.take(), Some(Err(expected.into())));
            harness.expect_nothing_sent();
        }
    }

    for headers in requests() {
        let result = harness.operate_no_ack(headers);
        assert_eq!(result.take(), Some(Err(expected.into())));
        harness.expect_nothing_sent();
    }
}

// catches a command whose control code doesn't survive encoding, in any header of any command
// mode, that is sent instead of rejected
#[test]
fn non_canonical_control_codes_are_rejected_before_anything_is_sent() {
    let mut master = quiet_association();
    let mut harness = master.begin();

    for code in non_canonical_codes() {
        let requests = || requests_containing(Group12Var1::from_code(code));
        check_rejected(
            &mut harness,
            requests,
            BadEncoding::ControlCode(code).into(),
        );
    }
}

// catches a command status that would be sent as another one, `Unknown(0)` sent as SUCCESS, sent
// instead of rejected, in any command object and any header of any command mode
#[test]
fn command_statuses_sent_as_another_one_are_rejected_before_anything_is_sent() {
    let mut master = quiet_association();
    let mut harness = master.begin();

    for status in [CommandStatus::Unknown(0), CommandStatus::Unknown(4)] {
        let crob = Group12Var1 {
            status,
            ..Group12Var1::from_op_type(OpType::LatchOn)
        };
        let requests = || {
            let mut requests = requests_containing(crob);
            requests.extend(analog_requests_with_status(status));
            requests
        };
        check_rejected(
            &mut harness,
            requests,
            BadEncoding::CommandStatus(status).into(),
        );
    }
}

// catches a master that rejects every command status but SUCCESS, not only one sent as another
#[test]
fn command_statuses_that_encode_as_themselves_are_sent() {
    let mut master = quiet_association();
    let mut harness = master.begin();

    for (seq, status, byte) in [
        (0, CommandStatus::Undefined, 127),
        (1, CommandStatus::Unknown(200), 200),
    ] {
        let crob = Group12Var1 {
            status,
            ..Group12Var1::from_op_type(OpType::LatchOn)
        };
        let result = harness.operate_no_ack(CommandBuilder::single_header_u16(crob, 3));
        let mut expected = latch_on_3_request(NO_ACK, seq);
        *expected.last_mut().unwrap() = byte;
        harness.expect_write(&expected);
        assert_eq!(result.take(), Some(Ok(())));
    }
}
