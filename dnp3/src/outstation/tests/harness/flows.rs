// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Setup steps and expected values that tests in several files share

use std::time::Duration;

use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::app::Period;
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::{
    Add, BinaryInputConfig, Database, EventClass, Update, UpdateOptions,
};
use crate::outstation::tests::harness::{
    empty_response, null_unsolicited, unsolicited_confirm, Event, OutstationHarness,
    ENABLE_UNSOLICITED_SEQ_0,
};
use crate::outstation::{BufferState, ClassCount, PointType, TypeCount};

/// expect the null unsolicited response sent at startup and confirm it
pub(crate) async fn confirm_null_unsolicited(harness: &mut OutstationHarness) {
    harness.expect_response(&null_unsolicited(0)).await;
    harness.check_events(&[Event::EnterUnsolicitedConfirmWait(0)]);
    harness.send_and_process(&unsolicited_confirm(0)).await;
    harness.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
}

/// enable unsolicited responses for classes 1, 2 and 3, answered with the restart IIN
pub(crate) async fn enable_unsolicited(harness: &mut OutstationHarness) {
    harness
        .test_request_response(ENABLE_UNSOLICITED_SEQ_0, &empty_response(0, 0))
        .await;
}

/// run the outstation for `duration` of paused time and check that it sends nothing and makes no
/// callbacks
pub(crate) async fn expect_silence(harness: &mut OutstationHarness, duration: Duration) {
    tokio::time::sleep(duration).await;
    harness.expect_no_response();
    harness.check_no_events();
}

/// `config` without link status requests, which would break silences and the model's timeline
pub(crate) fn without_keep_alive(mut config: OutstationConfig) -> OutstationConfig {
    config.keep_alive = None;
    config
}

/// `config` with a link status request after `period` without link activity
pub(crate) fn with_keep_alive(mut config: OutstationConfig, period: Duration) -> OutstationConfig {
    config.keep_alive = Some(Period::saturating(period));
    config
}

/// class 1 binary input 0, updated to true with an event
pub(crate) fn add_binary_event(db: &mut Database) {
    db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    db.update(
        0,
        &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
        UpdateOptions::default(),
    );
}

/// a buffer with no events
pub(crate) fn empty_buffer_state() -> BufferState {
    BufferState {
        classes: ClassCount {
            num_class_1: 0,
            num_class_2: 0,
            num_class_3: 0,
        },
        types: TypeCount {
            num_binary_input: 0,
            num_double_bit_binary_input: 0,
            num_binary_output_status: 0,
            num_counter: 0,
            num_frozen_counter: 0,
            num_analog: 0,
            num_analog_output_status: 0,
            num_octet_string: 0,
        },
    }
}

/// a buffer with `count` events, each of `class` and of a point of type `point`
pub(crate) fn buffer_state(count: usize, class: EventClass, point: PointType) -> BufferState {
    let mut state = empty_buffer_state();
    let classes = &mut state.classes;
    *match class {
        EventClass::Class1 => &mut classes.num_class_1,
        EventClass::Class2 => &mut classes.num_class_2,
        EventClass::Class3 => &mut classes.num_class_3,
    } = count;
    let types = &mut state.types;
    *match point {
        PointType::BinaryInput => &mut types.num_binary_input,
        PointType::DoubleBitBinaryInput => &mut types.num_double_bit_binary_input,
        PointType::BinaryOutputStatus => &mut types.num_binary_output_status,
        PointType::Counter => &mut types.num_counter,
        PointType::FrozenCounter => &mut types.num_frozen_counter,
        PointType::AnalogInput => &mut types.num_analog,
        PointType::AnalogOutputStatus => &mut types.num_analog_output_status,
        PointType::OctetString => &mut types.num_octet_string,
    } = count;
    state
}

/// a buffer with `count` class 1 binary input events
pub(crate) fn class_1_binaries(count: usize) -> BufferState {
    buffer_state(count, EventClass::Class1, PointType::BinaryInput)
}
