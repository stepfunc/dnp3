// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Setup steps and expected values that tests in several files share

use core::num::NonZeroU16;
use core::time::Duration;

use crate::app::measurement::{BinaryInput, Flags, OctetString, Time};
use crate::app::{BufferSize, Period};
use crate::link::{EndpointAddress, LinkErrorMode};
use crate::outstation::config::{
    ChannelConfig, OutstationConfig, OutstationTransport, UnsolicitedHold,
};
use crate::outstation::database::{
    Add, BinaryInputConfig, Database, DatabaseConfig, EventBufferConfig, EventClass,
    OctetStringConfig, Update, UpdateInfo, UpdateOptions,
};
use crate::outstation::tests::harness::{octets, ChannelOfOne, Event, Remaining, TestOutstation};
use crate::outstation::{ClassCount, PointIndices, PointType};

/// The library's default configuration of the harness outstation
pub(crate) fn get_library_default_config() -> OutstationConfig {
    OutstationConfig::new(EndpointAddress::try_new(10).unwrap())
}

/// The harness configuration: the library's defaults with broadcast processing on
pub(crate) fn get_default_config() -> OutstationConfig {
    get_library_default_config().process_broadcast(true)
}

/// The harness configuration with unsolicited responses on
pub(crate) fn get_default_unsolicited_config() -> OutstationConfig {
    get_default_config().support_unsolicited(true)
}

/// The harness configuration with solicited fragments of the smallest size
pub(crate) fn min_fragment_config() -> OutstationConfig {
    let mut config = get_default_config();
    config.solicited_buffer_size = BufferSize::min();
    config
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

/// A channel without keep-alives, which would break silences, of `stations`, added in that order,
/// each with the default database
pub(crate) fn channel(stations: &[OutstationConfig]) -> TestOutstation {
    channel_with(ChannelConfig::default().keep_alive(None), stations)
}

/// A channel with `channel`'s settings, on a stream, of `stations`, added in that order, each with
/// the default database
pub(crate) fn channel_with(
    channel: ChannelConfig,
    stations: &[OutstationConfig],
) -> TestOutstation {
    let stations: Vec<_> = stations.iter().map(|x| (*x, default_database())).collect();
    TestOutstation::with_outstations(
        channel,
        OutstationTransport::stream(LinkErrorMode::Close),
        &stations,
    )
}

/// An unsolicited hold of `hold`, which `count` events, if any, end early
pub(crate) fn unsolicited_hold(hold: Duration, count: Option<u16>) -> UnsolicitedHold {
    let unsolicited = UnsolicitedHold::new(Period::saturating(hold));
    match count {
        Some(count) => unsolicited.or_count(NonZeroU16::new(count).unwrap()),
        None => unsolicited,
    }
}

/// binary input `index` changes to `value`, which makes an event in its class
pub(crate) fn set_binary(db: &mut Database, index: u16, value: bool) {
    db.update(
        index,
        &BinaryInput::new(value, Flags::ONLINE, Time::synchronized(0)),
        UpdateOptions::default(),
    );
}

pub(crate) fn add_binary_event(db: &mut Database) {
    db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    set_binary(db, 0, true);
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
        set_binary(db, index, true);
    }
}

/// class 1 octet string `index`, updated to `len` bytes, which makes an event, and what the update
/// did to the event buffer
pub(crate) fn add_octet_event(db: &mut Database, index: u16, len: usize) -> UpdateInfo {
    db.add(
        index,
        Some(EventClass::Class1),
        OctetStringConfig::default(),
    );
    db.update(
        index,
        &OctetString::new(&octets(index, len)).unwrap(),
        UpdateOptions::default(),
    )
}

/// the callbacks of an accepted ASSIGN_CLASS that assigns every binary input to `class`
pub(crate) fn assigned_all_binary_inputs(class: Option<EventClass>) -> [Event; 3] {
    [
        Event::BeginAssignClass,
        Event::AssignClass(PointType::BinaryInput, PointIndices::All, class),
        Event::EndAssignClass,
    ]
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
