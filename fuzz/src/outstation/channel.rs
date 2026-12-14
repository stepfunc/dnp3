// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The channel a case runs: two outstations, configured as the case says, on a stream

use std::cell::RefCell;
use std::num::NonZeroU16;
use std::rc::Rc;
use std::time::Duration;

use dnp3_core::app::{BufferSize, Period};
use dnp3_core::driver::MonotonicTime;
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::outstation::database::{
    Add, AnalogInputConfig, BinaryInputConfig, CounterConfig, Database, DatabaseConfig,
    EventBufferConfig, EventClass,
};
use dnp3_core::outstation::{
    ChannelConfig, Outstation, OutstationConfig, OutstationSetup, OutstationTransport, Session,
    UnsolicitedHold,
};

use super::app::{FuzzApp, Record};
use super::case::{Case, ChannelCase, MASTER, STATIONS};

pub(super) type Channel = Outstation<FuzzApp, Database>;
pub(super) type ChannelSession<'a> = Session<'a, FuzzApp, Database>;

/// The points of each type each outstation has, whose classes go none, 1, 2, 3, none, ...
const POINTS: u16 = 40;

/// How far apart the indices of the binary inputs are
pub(super) const BINARY_SPACING: u16 = 3;
/// How far apart the indices of the analog inputs are
pub(super) const ANALOG_SPACING: u16 = 1;
/// How far apart the indices of the counters are
pub(super) const COUNTER_SPACING: u16 = 2;

/// How long an outstation waits for a confirm
const CONFIRM_TIMEOUT: Period = Period::from_millis(1000);

/// How long a selection lasts, in milliseconds
pub(super) const SELECT_TIMEOUT: u64 = 3000;

/// Build the channel of two outstations that `case` describes
pub(super) fn channel(case: &Case, records: &[Rc<RefCell<Record>>; 2]) -> Channel {
    let mut setup = OutstationSetup::new();
    for (address, record) in STATIONS.into_iter().zip(records) {
        let application = FuzzApp::new(case.application, Rc::clone(record));
        setup
            .add_outstation(
                station_config(address, &case.channel),
                database(&case.channel),
                application,
            )
            .expect("an outstation of the channel");
    }
    let mode = if case.channel.close_on_error {
        LinkErrorMode::Close
    } else {
        LinkErrorMode::Discard
    };
    Outstation::new(
        &ChannelConfig::default(),
        setup,
        OutstationTransport::stream(mode),
        MonotonicTime::from_elapsed(Duration::ZERO),
    )
}

fn station_config(address: u16, case: &ChannelCase) -> OutstationConfig {
    let config = OutstationConfig::new(endpoint(address))
        .master_address(endpoint(MASTER))
        .support_unsolicited(case.unsolicited)
        .process_broadcast(case.broadcast)
        .respond_to_any_master(case.any_master)
        .respond_to_self_address(case.self_address)
        .confirm_timeout(CONFIRM_TIMEOUT)
        .select_timeout(Period::from_millis(SELECT_TIMEOUT))
        .solicited_buffer_size(response_buffer(case))
        .unsolicited_buffer_size(response_buffer(case));
    let Some((hold, count)) = case.hold else {
        return config;
    };
    let hold = UnsolicitedHold::new(Period::from_millis(u64::from(hold)));
    let hold = match NonZeroU16::new(u16::from(count)) {
        Some(count) => hold.or_count(count),
        None => hold,
    };
    config.unsolicited_hold(Some(hold))
}

pub(super) fn response_buffer(case: &ChannelCase) -> BufferSize {
    if case.small_buffers {
        BufferSize::min()
    } else {
        BufferSize::default()
    }
}

fn database(case: &ChannelCase) -> Database {
    let events = EventBufferConfig::all_classes(u16::from(case.max_events));
    let mut database = Database::new(DatabaseConfig::new(events));
    let classes = [
        None,
        Some(EventClass::Class1),
        Some(EventClass::Class2),
        Some(EventClass::Class3),
    ];
    for (point, class) in (0..POINTS).zip(classes.into_iter().cycle()) {
        database.add(point * BINARY_SPACING, class, BinaryInputConfig::default());
        database.add(point * ANALOG_SPACING, class, AnalogInputConfig::default());
        database.add(point * COUNTER_SPACING, class, CounterConfig::default());
    }
    database
}

/// The class, 1 to 3, of the events of the point at `index` of a type whose indices are
/// `spacing` apart, or 0 if it has none
pub(super) fn event_class(index: u16, spacing: u16) -> u8 {
    u8::try_from(index / spacing % 4).expect("a class")
}

pub(super) fn endpoint(address: u16) -> EndpointAddress {
    EndpointAddress::try_new(address).expect("an endpoint address")
}
