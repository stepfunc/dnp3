// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Setup steps and expected values that tests in several files share

use core::num::NonZeroU16;
use core::time::Duration;

use crate::app::measurement::{BinaryInput, Flags, Time};
use crate::app::{BufferSize, Period};
use crate::link::{EndpointAddress, LinkErrorMode};
use crate::outstation::config::{
    ChannelConfig, OutstationConfig, OutstationTransport, UnsolicitedHold,
};
use crate::outstation::database::{
    Add, BinaryInputConfig, Database, DatabaseConfig, EventBufferConfig, EventClass, Update,
    UpdateOptions,
};
use crate::outstation::tests::harness::{ChannelOfOne, Event, Remaining, TestOutstation};
use crate::outstation::{ClassCount, PointIndices, PointType};
use crate::util::test_support::named_case;

/// The library's default configuration of the harness outstation
pub(crate) fn get_library_default_config() -> OutstationConfig {
    OutstationConfig::new(EndpointAddress::try_new(10).unwrap())
}

/// The harness configuration: the library's defaults with broadcast processing on
pub(crate) fn get_default_config() -> OutstationConfig {
    get_library_default_config().process_broadcast(true)
}

/// The harness configuration with unsolicited responses on
/// the default configuration with the smallest solicited fragments, 249 bytes, which leave 245 for
/// objects
pub(crate) fn min_fragment_config() -> OutstationConfig {
    let mut config = get_default_config();
    config.session.solicited_buffer_size = BufferSize::min();
    config
}

pub(crate) fn get_default_unsolicited_config() -> OutstationConfig {
    get_default_config().support_unsolicited(true)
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

/// Send `request` to an outstation with `database`, whose points and events `setup` installs, and
/// expect `response`, then the application asked for the time if `asks_time`: once answered at
/// once, in idle, and once held by the unsolicited confirm wait of a response that carried
/// `setup`'s events, which there must be, until the wait times out, which returns the events. A
/// READ answers the same either way
pub(crate) fn check_read_at_once_and_held<F: Fn(&mut Database)>(
    database: DatabaseConfig,
    setup: F,
    request: &[u8],
    response: &[u8],
    asks_time: bool,
) {
    let mut events = Vec::new();
    if asks_time {
        events.push(Event::CurrentTime);
    }
    if response[0] & 0x20 != 0 {
        events.push(Event::EnterSolicitedConfirmWait(0));
    }

    named_case("at once", || {
        let mut outstation = TestOutstation::with_database(get_default_config(), database);
        let mut harness = outstation.begin();
        harness.transaction(&setup);

        harness.test_request_response(request, response);
        harness.check_events(&events);
    });
    named_case("held", || {
        let mut outstation =
            TestOutstation::with_database(get_default_unsolicited_config(), database);
        let mut harness = outstation.begin_unsolicited();
        harness.transaction(&setup);
        // the unsolicited response with the events, which the test doesn't examine
        harness.next_response();
        harness.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);

        harness.test_request_no_response(request);
        harness.advance_to_next_deadline();
        harness.check_events(&[Event::UnsolicitedConfirmTimeout(1, false)]);
        harness.expect_response(response);
        harness.check_events(&events);
    });
}
