// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Setup steps and expected values that tests in several files share

use core::time::Duration;

use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::app::Period;
use crate::link::EndpointAddress;
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::{
    Add, BinaryInputConfig, Database, DatabaseConfig, EventBufferConfig, EventClass, Update,
    UpdateOptions,
};
use crate::outstation::{BufferState, ClassCount, PointType, TypeCount};

/// The library's default configuration of the harness outstation
pub(crate) fn get_library_default_config() -> OutstationConfig {
    OutstationConfig::new(
        EndpointAddress::try_new(10).unwrap(),
        EndpointAddress::try_new(1).unwrap(),
    )
}

/// The harness configuration: the library's defaults with broadcast processing on
pub(crate) fn get_default_config() -> OutstationConfig {
    get_library_default_config().broadcast(true)
}

/// The harness configuration with unsolicited responses on
pub(crate) fn get_default_unsolicited_config() -> OutstationConfig {
    get_default_config().unsolicited(true)
}

/// The database of the harness unless a test gives its own
pub(crate) fn default_database() -> DatabaseConfig {
    DatabaseConfig::new(EventBufferConfig::all_types(5))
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

/// class 1 binary inputs 0 to `count - 1`, the first `events` of them updated to true with an event
pub(crate) fn add_binaries(db: &mut Database, count: u16, events: u16) {
    for index in 0..count {
        db.add(
            index,
            Some(EventClass::Class1),
            BinaryInputConfig::default(),
        );
    }
    for index in 0..events {
        db.update(
            index,
            &BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0)),
            UpdateOptions::default(),
        );
    }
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
