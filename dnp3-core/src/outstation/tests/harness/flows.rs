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
use crate::outstation::config::{ChannelConfig, OutstationConfig};
use crate::outstation::database::{
    Add, BinaryInputConfig, Database, DatabaseConfig, EventBufferConfig, EventClass, Update,
    UpdateOptions,
};
use crate::outstation::tests::harness::{ChannelOfOne, Remaining};
use crate::outstation::{ClassCount, PointType};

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
    DatabaseConfig::new(EventBufferConfig::all_classes(5))
}

/// `config` without link status requests, which would break silences and the model's timeline
/// `config` on a channel that sends no keep-alives
pub(crate) fn without_keep_alive(config: OutstationConfig) -> ChannelOfOne {
    ChannelOfOne {
        channel: ChannelConfig::default().keep_alive(None),
        outstation: config,
    }
}

/// `config` on a channel that sends a keep-alive after `period` without a message from the master
pub(crate) fn with_keep_alive(config: OutstationConfig, period: Duration) -> ChannelOfOne {
    ChannelOfOne {
        channel: ChannelConfig::default().keep_alive(Some(Period::saturating(period))),
        outstation: config,
    }
}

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
pub(crate) fn empty_buffer_state() -> Remaining {
    Remaining::new(ClassCount::default(), |_| 0)
}

/// a buffer with `count` events of `point_type`, all in `class`
pub(crate) fn buffer_state(count: usize, class: EventClass, point_type: PointType) -> Remaining {
    let mut classes = ClassCount::default();
    *classes.get_mut(class) = count;
    Remaining::new(classes, |t| if t == point_type { count } else { 0 })
}

/// a buffer with `count` class 1 binary input events
pub(crate) fn class_1_binaries(count: usize) -> Remaining {
    buffer_state(count, EventClass::Class1, PointType::BinaryInput)
}
