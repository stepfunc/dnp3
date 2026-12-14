// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use scursor::WriteCursor;

use super::*;
use crate::app::attr::AttrSet;
use crate::app::measurement::*;
use crate::app::{EventClasses, Timestamp};
use crate::outstation::database::details::WriteProgress;
use crate::outstation::read_log::Tracing;
use crate::outstation::ClassCount;

// catches an attribute definition error classified as the wrong kind, which the FFI reports
#[test]
fn every_attribute_definition_error_has_its_kind() {
    use crate::app::attr::{AttrDataType, BadAttribute, TypeError};
    let type_error = TypeError::new(AttrDataType::VisibleString, AttrDataType::UnsignedInt);
    let rows = [
        (
            AttrDefErrorDetail::AlreadyDefined,
            AttrDefErrorKind::AlreadyDefined,
        ),
        (
            AttrDefErrorDetail::BadType(type_error),
            AttrDefErrorKind::BadType,
        ),
        (
            AttrDefErrorDetail::ReservedVariation(0),
            AttrDefErrorKind::ReservedVariation,
        ),
        (
            AttrDefErrorDetail::NotWritable(AttrSet::Default, 1),
            AttrDefErrorKind::NotWritable,
        ),
        (
            AttrDefErrorDetail::BadValue(BadAttribute::BadLength(256)),
            AttrDefErrorKind::BadValue,
        ),
    ];
    for (detail, kind) in rows {
        assert_eq!(AttrDefError(detail).kind(), kind, "{detail:?}");
    }
}

const fn binary(val: bool) -> BinaryInput {
    BinaryInput::new(val, Flags::ONLINE, Time::Synchronized(Timestamp::zero()))
}

#[test]
fn returns_no_point_if_point_not_added() {
    let mut db = Database::create(
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        ClassZeroConfig::default(),
        EventBufferConfig::all_classes(10),
    );
    assert_eq!(
        UpdateInfo::NoPoint,
        db.update(0, &binary(true), UpdateOptions::default())
    );
}

#[test]
fn returns_no_event_if_class_space_zero() {
    let mut db = Database::create(
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        ClassZeroConfig::default(),
        EventBufferConfig::all_classes(1).max_class_2(0),
    );
    db.add(0, Some(EventClass::Class2), BinaryInputConfig::default());
    assert_eq!(
        UpdateInfo::NoEvent,
        db.update(0, &binary(true), UpdateOptions::default())
    );
}

#[test]
fn returns_created_if_event_detected() {
    let mut db = Database::create(
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        ClassZeroConfig::default(),
        EventBufferConfig::all_classes(3),
    );
    db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    assert_eq!(
        UpdateInfo::Created(0),
        db.update(0, &binary(true), UpdateOptions::default())
    );
    assert_eq!(
        UpdateInfo::Created(1),
        db.update(0, &binary(false), UpdateOptions::default())
    );
    assert_eq!(
        UpdateInfo::Created(2),
        db.update(0, &binary(true), UpdateOptions::default())
    );
}

#[test]
fn returns_overflow_when_event_discarded() {
    let mut db = Database::create(
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        ClassZeroConfig::default(),
        EventBufferConfig::all_classes(1),
    );
    db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    db.add(0, Some(EventClass::Class1), CounterConfig::default());
    assert_eq!(
        UpdateInfo::Created(0),
        db.update(0, &binary(true), UpdateOptions::default())
    );
    // the class is full, so the counter event discards the binary event
    let counter = Counter::new(1, Flags::ONLINE, Time::Synchronized(Timestamp::zero()));
    assert_eq!(
        UpdateInfo::Overflow {
            created: 1,
            discarded: 0
        },
        db.update(0, &counter, UpdateOptions::default())
    );
    assert_eq!(
        UpdateInfo::Overflow {
            created: 2,
            discarded: 1
        },
        db.update(0, &binary(false), UpdateOptions::default())
    );
}

#[test]
fn returns_overflow_no_event_if_no_change() {
    let mut db = Database::create(
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        ClassZeroConfig::default(),
        EventBufferConfig::all_classes(1),
    );
    db.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
    assert_eq!(
        UpdateInfo::Created(0),
        db.update(0, &binary(true), UpdateOptions::default())
    );
    assert_eq!(
        UpdateInfo::NoEvent,
        db.update(0, &binary(true), UpdateOptions::default())
    );
}

/// An unsolicited selection starts from a reset even when its classes hold no events: after a
/// partial unsolicited response of class 2 events and its confirm, with class 2 then disabled, the
/// next selection, of class 1 alone, unselects the class 2 events the response left selected, so
/// they can be discarded. Catches the check for unwritten events moved before the reset.
#[test]
fn an_unsolicited_selection_of_classes_without_events_unselects_the_leftovers() {
    let mut db = Database::create(
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        ClassZeroConfig::default(),
        EventBufferConfig::all_classes(3),
    );
    db.add(0, Some(EventClass::Class2), BinaryInputConfig::default());
    for (id, value) in [(0, true), (1, false), (2, true)] {
        assert_eq!(
            UpdateInfo::Created(id),
            db.update(0, &binary(value), UpdateOptions::default())
        );
    }

    // 8 bytes hold a g2v1 header and one event
    let mut fragment = [0u8; 8];
    assert_eq!(
        db.write_unsolicited::<Tracing>(
            EventClasses::new(true, true, false),
            &mut WriteCursor::new(&mut fragment)
        ),
        (1, WriteProgress::Partial)
    );
    let mut cleared = Vec::new();
    db.inner.clear_written_events(|id| cleared.push(id));
    assert_eq!(cleared, [0]);

    let mut fragment = [0u8; 8];
    assert_eq!(
        db.write_unsolicited::<Tracing>(
            EventClasses::new(true, false, false),
            &mut WriteCursor::new(&mut fragment)
        ),
        (0, WriteProgress::Complete)
    );
    assert_eq!(
        db.discard_unselected_events(EventClasses::all()),
        ClassCount {
            num_class_1: 0,
            num_class_2: 2,
            num_class_3: 0
        }
    );
}

const INVALID_DEADBANDS: [f64; 3] = [f64::NAN, -1.0, f64::NEG_INFINITY];
const VALID_DEADBANDS: [f64; 5] = [0.0, -0.0, 1.5, 1e-310, f64::INFINITY];

fn empty_db() -> Database {
    Database::create(
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        ClassZeroConfig::default(),
        EventBufferConfig::all_classes(1),
    )
}

#[test]
fn analog_deadband_rejects_negative_and_nan() {
    for deadband in INVALID_DEADBANDS {
        assert!(AnalogDeadband::new(deadband).is_err(), "{deadband}");
    }
}

#[test]
fn accepts_analog_points_with_valid_deadband() {
    for value in VALID_DEADBANDS {
        let deadband = AnalogDeadband::new(value).unwrap();
        let mut db = empty_db();
        let input = AnalogInputConfig {
            deadband,
            ..Default::default()
        };
        let output = AnalogOutputStatusConfig {
            deadband,
            ..Default::default()
        };
        assert!(db.add(0, Some(EventClass::Class1), input), "{value}");
        assert!(db.add(0, Some(EventClass::Class1), output), "{value}");
        assert!(Get::<AnalogInput>::get(&db, 0).is_some(), "{value}");
        assert!(Get::<AnalogOutputStatus>::get(&db, 0).is_some(), "{value}");
    }
}

fn time() -> Time {
    Time::Synchronized(Timestamp::zero())
}

#[test]
fn infinite_analog_input_deadband_only_reports_flag_and_nan_changes() {
    let mut db = Database::create(
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        ClassZeroConfig::default(),
        EventBufferConfig::all_classes(10),
    );
    let config = AnalogInputConfig {
        deadband: AnalogDeadband::new(f64::INFINITY).unwrap(),
        ..Default::default()
    };
    assert!(db.add(0, Some(EventClass::Class1), config));

    let options = UpdateOptions::default();
    let online = Flags::ONLINE;
    let forced = Flags::ONLINE | Flags::LOCAL_FORCED;

    // RESTART -> ONLINE
    assert_eq!(
        UpdateInfo::Created(0),
        db.update(0, &AnalogInput::new(0.0, online, time()), options)
    );
    for value in [f64::MAX, f64::MIN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            UpdateInfo::NoEvent,
            db.update(0, &AnalogInput::new(value, online, time()), options),
            "{value}"
        );
    }
    // a change to or from NaN is an event, NaN to NaN isn't
    assert_eq!(
        UpdateInfo::Created(1),
        db.update(0, &AnalogInput::new(f64::NAN, online, time()), options)
    );
    assert_eq!(
        UpdateInfo::NoEvent,
        db.update(0, &AnalogInput::new(f64::NAN, online, time()), options)
    );
    assert_eq!(
        UpdateInfo::Created(2),
        db.update(0, &AnalogInput::new(1.0, online, time()), options)
    );
    assert_eq!(
        UpdateInfo::Created(3),
        db.update(0, &AnalogInput::new(1.0, forced, time()), options)
    );
}

#[test]
fn infinite_analog_output_status_deadband_only_reports_flag_and_nan_changes() {
    let mut db = Database::create(
        DatabaseConfig::DEFAULT_MAX_READ_SELECTION,
        ClassZeroConfig::default(),
        EventBufferConfig::all_classes(10),
    );
    let config = AnalogOutputStatusConfig {
        deadband: AnalogDeadband::new(f64::INFINITY).unwrap(),
        ..Default::default()
    };
    assert!(db.add(0, Some(EventClass::Class1), config));

    let options = UpdateOptions::default();
    let online = Flags::ONLINE;
    let forced = Flags::ONLINE | Flags::LOCAL_FORCED;

    // RESTART -> ONLINE
    assert_eq!(
        UpdateInfo::Created(0),
        db.update(0, &AnalogOutputStatus::new(0.0, online, time()), options)
    );
    for value in [f64::MAX, f64::MIN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            UpdateInfo::NoEvent,
            db.update(0, &AnalogOutputStatus::new(value, online, time()), options),
            "{value}"
        );
    }
    // a change to or from NaN is an event, NaN to NaN isn't
    assert_eq!(
        UpdateInfo::Created(1),
        db.update(
            0,
            &AnalogOutputStatus::new(f64::NAN, online, time()),
            options
        )
    );
    assert_eq!(
        UpdateInfo::NoEvent,
        db.update(
            0,
            &AnalogOutputStatus::new(f64::NAN, online, time()),
            options
        )
    );
    assert_eq!(
        UpdateInfo::Created(2),
        db.update(0, &AnalogOutputStatus::new(1.0, online, time()), options)
    );
    assert_eq!(
        UpdateInfo::Created(3),
        db.update(0, &AnalogOutputStatus::new(1.0, forced, time()), options)
    );
}
