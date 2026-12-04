// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The variation an event is reported in follows the time it carries: an event with an
//! unsynchronized time goes in a relative-time variation after a common time of occurrence, where
//! there is one, and an event without a time goes in the variation without time. Either way the
//! events keep their order of occurrence, whether the READ names a class or the variation

use crate::app::measurement::*;
use crate::outstation::database::*;
use crate::outstation::tests::harness::core_harness::new_harness;
use crate::outstation::tests::harness::*;
use crate::util::test_support::named_case;

/// what a case adds to the database: a point at index 0, or 0 and 1, and its events
type Events = fn(&mut Database);

/// READ of all objects of a group and variation
const fn read_all(group: u8, variation: u8) -> [u8; 5] {
    [0xC0, 0x01, group, variation, 0x06]
}

/// Each case adds its events, READs them with `request`, and expects `objects` in a response that
/// asks for a confirm
fn check_reads(cases: &[(&str, Events, [u8; 5], &[u8])]) {
    for &(case, events, request, objects) in cases {
        named_case(case, || {
            let mut harness = new_harness(get_default_config());
            harness.transaction(events);

            harness.test_request_response(
                &request,
                &with_objects(solicited(0, true, iin1::RESTART, 0), objects),
            );
            harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);
        });
    }
}

/// binary inputs 0 and 1 with the event variation `e_var`, then an event for each of `events`
/// (index, value, time)
fn binary_events(
    db: &mut Database,
    e_var: EventBinaryInputVariation,
    events: &[(u16, bool, Time)],
) {
    for index in [0, 1] {
        db.add(
            index,
            Some(EventClass::Class1),
            BinaryInputConfig {
                s_var: StaticBinaryInputVariation::Group1Var2,
                e_var,
            },
        );
    }
    for &(index, value, time) in events {
        db.update(
            index,
            &BinaryInput::new(value, Flags::ONLINE, time),
            UpdateOptions::default(),
        );
    }
}

/// double-bit binary input 0 with the default event variation g4v2, determined on with an
/// unsynchronized time, then determined off with a synchronized one
fn double_bit_events(db: &mut Database) {
    db.add(
        0,
        Some(EventClass::Class1),
        DoubleBitBinaryInputConfig {
            s_var: StaticDoubleBitBinaryInputVariation::Group3Var2,
            e_var: EventDoubleBitBinaryInputVariation::Group4Var2,
        },
    );
    for (value, time) in [
        (DoubleBit::DeterminedOn, Time::unsynchronized(1)),
        (DoubleBit::DeterminedOff, Time::synchronized(2)),
    ] {
        db.update(
            0,
            &DoubleBitBinaryInput::new(value, Flags::ONLINE, time),
            UpdateOptions::default(),
        );
    }
}

/// A wrong implementation reports an unsynchronized time as synchronized, omits or misplaces the
/// common time of occurrence, or groups the events by variation instead of by occurrence
#[test]
fn unsynchronized_events_are_reported_relative_to_a_common_time_of_occurrence() {
    check_reads(&[
        (
            "synchronized events in the default g2v2",
            |db| {
                binary_events(
                    db,
                    EventBinaryInputVariation::Group2Var2,
                    &[
                        (0, true, Time::synchronized(1)),
                        (1, true, Time::synchronized(2)),
                    ],
                )
            },
            read_class_1(0),
            &[
                // g2v2 (count of 2)
                0x02, 0x02, 0x28, 0x02, 0x00, // index 0 at 1
                0x00, 0x00, 0x81, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, // index 1 at 2
                0x01, 0x00, 0x81, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
        ),
        (
            "unsynchronized events for the default g2v2, in g2v3 after g51v2",
            |db| {
                binary_events(
                    db,
                    EventBinaryInputVariation::Group2Var2,
                    &[
                        (0, true, Time::unsynchronized(1)),
                        (1, true, Time::unsynchronized(3)),
                    ],
                )
            },
            read_class_1(0),
            &[
                // g51v2 at 1
                0x33, 0x02, 0x07, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00,
                0x00, // g2v3 (count of 2)
                0x02, 0x03, 0x28, 0x02, 0x00, // index 0 at +0, index 1 at +2
                0x00, 0x00, 0x81, 0x00, 0x00, 0x01, 0x00, 0x81, 0x02, 0x00,
            ],
        ),
        (
            "mixed events for the default g2v2, in order of occurrence",
            |db| {
                binary_events(
                    db,
                    EventBinaryInputVariation::Group2Var2,
                    &[
                        (0, true, Time::synchronized(1)),
                        (1, true, Time::unsynchronized(2)),
                        (0, false, Time::synchronized(3)),
                    ],
                )
            },
            read_class_1(0),
            &[
                // g2v2 (count of 1), index 0 at 1
                0x02, 0x02, 0x28, 0x01, 0x00, 0x00, 0x00, 0x81, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
                // g51v2 at 2
                0x33, 0x02, 0x07, 0x01, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
                // g2v3 (count of 1), index 1 at +0
                0x02, 0x03, 0x28, 0x01, 0x00, 0x01, 0x00, 0x81, 0x00, 0x00,
                // g2v2 (count of 1), index 0 at 3
                0x02, 0x02, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
        ),
        (
            "unsynchronized events for a READ of g2v2, in g2v3 after g51v2",
            |db| {
                binary_events(
                    db,
                    EventBinaryInputVariation::Group2Var1,
                    &[
                        (0, true, Time::unsynchronized(1)),
                        (1, true, Time::synchronized(2)),
                    ],
                )
            },
            read_all(2, 2),
            &[
                // g51v2 at 1
                0x33, 0x02, 0x07, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
                // g2v3 (count of 1), index 0 at +0
                0x02, 0x03, 0x28, 0x01, 0x00, 0x00, 0x00, 0x81, 0x00, 0x00,
                // g2v2 (count of 1), index 1 at 2
                0x02, 0x02, 0x28, 0x01, 0x00, 0x01, 0x00, 0x81, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
        ),
        (
            "mixed events for the default g4v2, in order of occurrence",
            double_bit_events,
            read_class_1(0),
            &[
                // g51v2 at 1
                0x33, 0x02, 0x07, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
                // g4v3 (count of 1), index 0 determined on at +0
                0x04, 0x03, 0x28, 0x01, 0x00, 0x00, 0x00, 0x81, 0x00, 0x00,
                // g4v2 (count of 1), index 0 determined off at 2
                0x04, 0x02, 0x28, 0x01, 0x00, 0x00, 0x00, 0x41, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
        ),
    ]);
}

fn binary_output_status_event(db: &mut Database, e_var: EventBinaryOutputStatusVariation) {
    db.add(
        0,
        Some(EventClass::Class1),
        BinaryOutputStatusConfig {
            s_var: StaticBinaryOutputStatusVariation::Group10Var2,
            e_var,
        },
    );
    db.update(
        0,
        &BinaryOutputStatus {
            value: true,
            flags: Flags::ONLINE,
            time: None,
        },
        UpdateOptions::default(),
    );
}

fn counter_event(db: &mut Database, e_var: EventCounterVariation) {
    db.add(
        0,
        Some(EventClass::Class1),
        CounterConfig {
            s_var: StaticCounterVariation::Group20Var1,
            e_var,
            deadband: 0,
        },
    );
    db.update(
        0,
        &Counter {
            value: 7,
            flags: Flags::ONLINE,
            time: None,
        },
        UpdateOptions::default(),
    );
}

fn frozen_counter_event(db: &mut Database, e_var: EventFrozenCounterVariation) {
    db.add(
        0,
        Some(EventClass::Class1),
        FrozenCounterConfig {
            s_var: StaticFrozenCounterVariation::Group21Var1,
            e_var,
            deadband: 0,
        },
    );
    db.update(
        0,
        &FrozenCounter {
            value: 7,
            flags: Flags::ONLINE,
            time: None,
        },
        UpdateOptions::default(),
    );
}

/// analog input 0, then an event for each of `times`, with the values 5, 6, 7 and so on
fn analog_input_events(
    db: &mut Database,
    e_var: EventAnalogInputVariation,
    times: &[Option<Time>],
) {
    db.add(
        0,
        Some(EventClass::Class1),
        AnalogInputConfig {
            s_var: StaticAnalogInputVariation::Group30Var1,
            e_var,
            deadband: AnalogDeadband::new(0.0).unwrap(),
        },
    );
    for (value, &time) in (5..).zip(times) {
        db.update(
            0,
            &AnalogInput {
                value: f64::from(value),
                flags: Flags::ONLINE,
                time,
            },
            UpdateOptions::default(),
        );
    }
}

fn analog_output_status_event(db: &mut Database, e_var: EventAnalogOutputStatusVariation) {
    db.add(
        0,
        Some(EventClass::Class1),
        AnalogOutputStatusConfig {
            s_var: StaticAnalogOutputStatusVariation::Group40Var1,
            e_var,
            deadband: AnalogDeadband::new(0.0).unwrap(),
        },
    );
    db.update(
        0,
        &AnalogOutputStatus {
            value: 2.5,
            flags: Flags::ONLINE,
            time: None,
        },
        UpdateOptions::default(),
    );
}

/// A wrong implementation reports an event without time in a variation with time, with a zero or
/// stale time, whether the variation comes from the point's configuration or from the READ
#[test]
fn events_without_time_are_reported_in_the_variation_without_time() {
    check_reads(&[
        (
            "the default g11v2, in g11v1",
            |db| binary_output_status_event(db, EventBinaryOutputStatusVariation::Group11Var2),
            read_class_1(0),
            // g11v1 (count of 1), index 0 on
            &[0x0B, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x81],
        ),
        (
            "a READ of g11v2, in g11v1",
            |db| binary_output_status_event(db, EventBinaryOutputStatusVariation::Group11Var1),
            read_all(11, 2),
            // g11v1 (count of 1), index 0 on
            &[0x0B, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x81],
        ),
        (
            "the default g22v5, in g22v1",
            |db| counter_event(db, EventCounterVariation::Group22Var5),
            read_class_1(0),
            // g22v1 (count of 1), index 0 value 7
            &[
                0x16, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x07, 0x00, 0x00, 0x00,
            ],
        ),
        (
            "a READ of g22v5, in g22v1",
            |db| counter_event(db, EventCounterVariation::Group22Var1),
            read_all(22, 5),
            // g22v1 (count of 1), index 0 value 7
            &[
                0x16, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x07, 0x00, 0x00, 0x00,
            ],
        ),
        (
            "a READ of g23v6, in g23v2",
            |db| frozen_counter_event(db, EventFrozenCounterVariation::Group23Var1),
            read_all(23, 6),
            // g23v2 (count of 1), index 0 value 7
            &[0x17, 0x02, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x07, 0x00],
        ),
        (
            "the default g32v3, in g32v1",
            |db| analog_input_events(db, EventAnalogInputVariation::Group32Var3, &[None]),
            read_class_1(0),
            // g32v1 (count of 1), index 0 value 5
            &[
                0x20, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05, 0x00, 0x00, 0x00,
            ],
        ),
        (
            "a READ of g32v3, in g32v1",
            |db| analog_input_events(db, EventAnalogInputVariation::Group32Var1, &[None]),
            read_all(32, 3),
            // g32v1 (count of 1), index 0 value 5
            &[
                0x20, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05, 0x00, 0x00, 0x00,
            ],
        ),
        (
            "the default g32v8, in g32v6",
            |db| analog_input_events(db, EventAnalogInputVariation::Group32Var8, &[None]),
            read_class_1(0),
            // g32v6 (count of 1), index 0 value 5.0
            &[
                0x20, 0x06, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x14, 0x40,
            ],
        ),
        (
            "the default g42v7, in g42v5",
            |db| analog_output_status_event(db, EventAnalogOutputStatusVariation::Group42Var7),
            read_class_1(0),
            // g42v5 (count of 1), index 0 value 2.5
            &[
                0x2A, 0x05, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x20, 0x40,
            ],
        ),
        (
            "a READ of g42v7, in g42v5",
            |db| analog_output_status_event(db, EventAnalogOutputStatusVariation::Group42Var1),
            read_all(42, 7),
            // g42v5 (count of 1), index 0 value 2.5
            &[
                0x2A, 0x05, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x20, 0x40,
            ],
        ),
    ]);
}

/// Analog events with and without time keep their order of occurrence, and an analog event keeps
/// an unsynchronized time, since analogs have no relative-time variation
#[test]
fn analog_events_with_and_without_time_are_reported_in_order_of_occurrence() {
    check_reads(&[
        (
            "mixed events for the default g32v3",
            |db| {
                analog_input_events(
                    db,
                    EventAnalogInputVariation::Group32Var3,
                    &[Some(Time::synchronized(1)), None],
                )
            },
            read_class_1(0),
            &[
                // g32v3 (count of 1), index 0 value 5 at 1
                0x20, 0x03, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05, 0x00, 0x00, 0x00, 0x01, 0x00,
                0x00, 0x00, 0x00, 0x00, // g32v1 (count of 1), index 0 value 6
                0x20, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x00, 0x00, 0x00,
            ],
        ),
        (
            "unsynchronized events for the default g32v3, in g32v3 with their time",
            |db| {
                analog_input_events(
                    db,
                    EventAnalogInputVariation::Group32Var3,
                    &[Some(Time::unsynchronized(1))],
                )
            },
            read_class_1(0),
            &[
                // g32v3 (count of 1), index 0 value 5 at 1
                0x20, 0x03, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05, 0x00, 0x00, 0x00, 0x01, 0x00,
                0x00, 0x00, 0x00, 0x00,
            ],
        ),
        (
            "mixed events for a READ of g32v3",
            |db| {
                analog_input_events(
                    db,
                    EventAnalogInputVariation::Group32Var1,
                    &[None, Some(Time::synchronized(2)), None],
                )
            },
            read_all(32, 3),
            &[
                // g32v1 (count of 1), index 0 value 5
                0x20, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05, 0x00, 0x00, 0x00,
                // g32v3 (count of 1), index 0 value 6 at 2
                0x20, 0x03, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x00, 0x00, 0x00, 0x02, 0x00,
                0x00, 0x00, 0x00, 0x00, // g32v1 (count of 1), index 0 value 7
                0x20, 0x01, 0x28, 0x01, 0x00, 0x00, 0x00, 0x01, 0x07, 0x00, 0x00, 0x00,
            ],
        ),
    ]);
}
