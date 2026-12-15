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

use dnp3_core::app::measurement::{
    BinaryInput, BinaryOutputStatus, DoubleBit, DoubleBitBinaryInput, Flags, Time,
};
use dnp3_core::app::Period;
use dnp3_core::driver::MonotonicTime;
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::outstation::database::{
    Add, AnalogInputConfig, AnalogOutputStatusConfig, BinaryInputConfig, BinaryOutputStatusConfig,
    ClassZeroConfig, CounterConfig, Database, DatabaseConfig, DoubleBitBinaryInputConfig,
    EventBufferConfig, EventClass, FrozenCounterConfig, OctetStringConfig,
    StaticBinaryOutputStatusVariation, Update, UpdateOptions,
};
use dnp3_core::outstation::{
    ChannelConfig, Outstation, OutstationConfig, OutstationSetup, OutstationTransport, Session,
    UnsolicitedHold,
};

use super::app::{FuzzApp, Record};
use super::attrs;
use super::case::{Case, ChannelCase, MASTER, STATIONS};

pub(super) type Channel = Outstation<FuzzApp, Database>;
pub(super) type ChannelSession<'a> = Session<'a, FuzzApp, Database>;

/// The points of each type each outstation has, whose classes go none, 1, 2, 3, none, ...
pub(super) const POINTS: u16 = 40;

/// The point types, and how far apart the indices of each type's points are unless a case puts
/// them next to each other, so they differ in which indices exist and which classes they have
#[derive(Copy, Clone, Debug)]
pub(super) enum PointType {
    Binary = 3,
    DoubleBit = 5,
    BinaryOutput = 4,
    Counter = 2,
    FrozenCounter = 6,
    Analog = 1,
    AnalogOutput = 7,
    OctetString = 8,
}

impl PointType {
    /// How far apart the indices of this type's points are: 1 if they're `contiguous`, so packed
    /// headers hold several values
    pub(super) fn spacing(self, contiguous: bool) -> u16 {
        if contiguous {
            1
        } else {
            self as u16
        }
    }
}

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
    let config = ChannelConfig::default().rx_buffer_size(case.channel.rx_buffer.size());
    Outstation::new(
        &config,
        setup,
        OutstationTransport::stream(mode),
        MonotonicTime::from_elapsed(Duration::ZERO),
    )
}

fn station_config(address: u16, case: &ChannelCase) -> OutstationConfig {
    let mut config = OutstationConfig::new(endpoint(address))
        .master_address(endpoint(MASTER))
        .support_unsolicited(case.unsolicited)
        .process_broadcast(case.broadcast)
        .respond_to_any_master(case.any_master)
        .respond_to_self_address(case.self_address)
        .confirm_timeout(tenths(case.confirm_timeout))
        .select_timeout(Period::from_millis(case.select_timeout.into()))
        .solicited_buffer_size(case.solicited_buffer.size())
        .unsolicited_buffer_size(case.unsolicited_buffer.size())
        .max_controls_per_request(case.max_controls.map(u16::from))
        .max_unsolicited_retries(case.max_unsolicited_retries.map(usize::from))
        .unsolicited_retry_delay(tenths(case.unsolicited_retry_delay));
    if let Some(max) = case.max_non_read_headers {
        config = config.max_non_read_headers(max.into());
    }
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

/// A period of `tenths` tenths of a second after the first, long enough that the deadlines of
/// time passing stay few
fn tenths(tenths: u8) -> Period {
    Period::from_millis(100 * (u64::from(tenths) + 1))
}

/// The index of the outstation that answers the self address, if one does: the first one added
/// that's configured to, from its own address
pub(super) fn self_station(case: &ChannelCase) -> Option<usize> {
    case.self_address.then_some(0)
}

/// How long a selection lasts, in milliseconds: a period is at least 1
pub(super) fn select_timeout(case: &ChannelCase) -> u64 {
    u64::from(case.select_timeout).max(1)
}

/// The events each class buffers
pub(super) fn max_events(case: &ChannelCase) -> [u16; 3] {
    case.max_events.map(u16::from)
}

fn database(case: &ChannelCase) -> Database {
    let [class1, class2, class3] = max_events(case);
    let events = EventBufferConfig::no_events()
        .max_class_1(class1)
        .max_class_2(class2)
        .max_class_3(class3);
    let toggled = |bit: u8| case.class_zero_toggled & (1 << bit) != 0;
    let class_zero = ClassZeroConfig::default()
        .binary(!toggled(0))
        .double_bit_binary(!toggled(1))
        .binary_output_status(!toggled(2))
        .counter(!toggled(3))
        .frozen_counter(!toggled(4))
        .analog(!toggled(5))
        .analog_output_status(!toggled(6))
        .octet_string(toggled(7));
    let config = DatabaseConfig::new(events)
        .class_zero(class_zero)
        .max_read_selection(
            DatabaseConfig::DEFAULT_MAX_READ_SELECTION + u16::from(case.extra_read_selection),
        );
    let mut database = Database::new(config);
    let classes = [
        None,
        Some(EventClass::Class1),
        Some(EventClass::Class2),
        Some(EventClass::Class3),
    ];
    for (point, class) in (0..POINTS).zip(classes.into_iter().cycle()) {
        let index = |point_type: PointType| point * point_type.spacing(case.contiguous);
        database.add(
            index(PointType::Binary),
            class,
            BinaryInputConfig::default(),
        );
        database.add(
            index(PointType::DoubleBit),
            class,
            DoubleBitBinaryInputConfig::default(),
        );
        let output = if case.packed_outputs {
            BinaryOutputStatusConfig::default()
                .s_var(StaticBinaryOutputStatusVariation::Group10Var1)
        } else {
            BinaryOutputStatusConfig::default()
        };
        database.add(index(PointType::BinaryOutput), class, output);
        database.add(index(PointType::Counter), class, CounterConfig::default());
        database.add(
            index(PointType::FrozenCounter),
            class,
            FrozenCounterConfig::default(),
        );
        database.add(
            index(PointType::Analog),
            class,
            AnalogInputConfig::default(),
        );
        database.add(
            index(PointType::AnalogOutput),
            class,
            AnalogOutputStatusConfig::default(),
        );
        database.add(
            index(PointType::OctetString),
            class,
            OctetStringConfig::default(),
        );
    }
    if case.online {
        set_online(&mut database, case.contiguous);
    }
    attrs::define(&mut database);
    database
}

/// Give the binary, double-bit and output status points values that are online, alternating
/// between on and off
fn set_online(database: &mut Database, contiguous: bool) {
    let time = Time::synchronized(0);
    let options = UpdateOptions::no_event();
    for point in 0..POINTS {
        let on = point % 2 == 1;
        let index = |point_type: PointType| point * point_type.spacing(contiguous);
        let binary = BinaryInput::new(on, Flags::ONLINE, time);
        database.update(index(PointType::Binary), &binary, options);
        let state = if on {
            DoubleBit::DeterminedOn
        } else {
            DoubleBit::DeterminedOff
        };
        let double_bit = DoubleBitBinaryInput::new(state, Flags::ONLINE, time);
        database.update(index(PointType::DoubleBit), &double_bit, options);
        let output = BinaryOutputStatus::new(on, Flags::ONLINE, time);
        database.update(index(PointType::BinaryOutput), &output, options);
    }
}

/// The class, 1 to 3, of the events of the point at `index` of a type whose indices are `spacing`
/// apart, or 0 if it has none
pub(super) fn event_class(index: u16, spacing: u16) -> u8 {
    u8::try_from(index / spacing % 4).expect("a class")
}

pub(super) fn endpoint(address: u16) -> EndpointAddress {
    EndpointAddress::try_new(address).expect("an endpoint address")
}
