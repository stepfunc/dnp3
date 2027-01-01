// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! An outstation's database and its changes, drawn from the input

use core::hint::black_box;

use super::app::measurement::*;
use super::input::Source;
use super::outstation::database::*;

pub(super) fn class(source: &mut Source) -> Option<EventClass> {
    source.pick(&[
        None,
        Some(EventClass::Class1),
        Some(EventClass::Class2),
        Some(EventClass::Class3),
    ])
}

pub(super) fn flags(source: &mut Source) -> Flags {
    Flags::new(source.u8())
}

pub(super) fn time(source: &mut Source) -> Option<Time> {
    match source.u8() % 3 {
        0 => None,
        1 => Some(Time::synchronized(source.u64())),
        _ => Some(Time::unsynchronized(source.u64())),
    }
}

pub(super) fn options(source: &mut Source) -> UpdateOptions {
    let mode = source.pick(&[EventMode::Detect, EventMode::Force, EventMode::Suppress]);
    UpdateOptions::new(source.bool(), mode)
}

pub(super) fn binary_input(source: &mut Source) -> BinaryInput {
    BinaryInput {
        value: source.bool(),
        flags: flags(source),
        time: time(source),
    }
}

pub(super) fn double_bit_binary_input(source: &mut Source) -> DoubleBitBinaryInput {
    DoubleBitBinaryInput {
        value: source.pick(&[
            DoubleBit::Intermediate,
            DoubleBit::DeterminedOff,
            DoubleBit::DeterminedOn,
            DoubleBit::Indeterminate,
        ]),
        flags: flags(source),
        time: time(source),
    }
}

pub(super) fn binary_output_status(source: &mut Source) -> BinaryOutputStatus {
    BinaryOutputStatus {
        value: source.bool(),
        flags: flags(source),
        time: time(source),
    }
}

pub(super) fn counter(source: &mut Source) -> Counter {
    Counter {
        value: source.u32(),
        flags: flags(source),
        time: time(source),
    }
}

pub(super) fn frozen_counter(source: &mut Source) -> FrozenCounter {
    FrozenCounter {
        value: source.u32(),
        flags: flags(source),
        time: time(source),
    }
}

pub(super) fn analog_input(source: &mut Source) -> AnalogInput {
    AnalogInput {
        value: f64::from_bits(source.u64()),
        flags: flags(source),
        time: time(source),
    }
}

pub(super) fn analog_output_status(source: &mut Source) -> AnalogOutputStatus {
    AnalogOutputStatus {
        value: f64::from_bits(source.u64()),
        flags: flags(source),
        time: time(source),
    }
}

pub(super) fn octet_string(source: &mut Source) -> Option<OctetString> {
    OctetString::new(&source.bytes()).ok()
}

pub(super) fn add(db: &mut Database, source: &mut Source) {
    let index = source.u16();
    let class = class(source);
    let added = match source.u8() % 8 {
        0 => db.add(
            index,
            class,
            BinaryInputConfig::default()
                .s_var(source.pick(&[
                    StaticBinaryInputVariation::Group1Var1,
                    StaticBinaryInputVariation::Group1Var2,
                ]))
                .e_var(source.pick(&[
                    EventBinaryInputVariation::Group2Var1,
                    EventBinaryInputVariation::Group2Var2,
                    EventBinaryInputVariation::Group2Var3,
                ])),
        ),
        1 => db.add(
            index,
            class,
            DoubleBitBinaryInputConfig::default()
                .s_var(source.pick(&[
                    StaticDoubleBitBinaryInputVariation::Group3Var1,
                    StaticDoubleBitBinaryInputVariation::Group3Var2,
                ]))
                .e_var(source.pick(&[
                    EventDoubleBitBinaryInputVariation::Group4Var1,
                    EventDoubleBitBinaryInputVariation::Group4Var2,
                    EventDoubleBitBinaryInputVariation::Group4Var3,
                ])),
        ),
        2 => db.add(
            index,
            class,
            BinaryOutputStatusConfig::default()
                .s_var(source.pick(&[
                    StaticBinaryOutputStatusVariation::Group10Var1,
                    StaticBinaryOutputStatusVariation::Group10Var2,
                ]))
                .e_var(source.pick(&[
                    EventBinaryOutputStatusVariation::Group11Var1,
                    EventBinaryOutputStatusVariation::Group11Var2,
                ])),
        ),
        3 => db.add(
            index,
            class,
            CounterConfig::default()
                .s_var(source.pick(&[
                    StaticCounterVariation::Group20Var1,
                    StaticCounterVariation::Group20Var2,
                    StaticCounterVariation::Group20Var5,
                    StaticCounterVariation::Group20Var6,
                ]))
                .e_var(source.pick(&[
                    EventCounterVariation::Group22Var1,
                    EventCounterVariation::Group22Var2,
                    EventCounterVariation::Group22Var5,
                    EventCounterVariation::Group22Var6,
                ]))
                .deadband(source.u32()),
        ),
        4 => db.add(
            index,
            class,
            FrozenCounterConfig::default()
                .s_var(source.pick(&[
                    StaticFrozenCounterVariation::Group21Var1,
                    StaticFrozenCounterVariation::Group21Var2,
                    StaticFrozenCounterVariation::Group21Var5,
                    StaticFrozenCounterVariation::Group21Var6,
                    StaticFrozenCounterVariation::Group21Var9,
                    StaticFrozenCounterVariation::Group21Var10,
                ]))
                .e_var(source.pick(&[
                    EventFrozenCounterVariation::Group23Var1,
                    EventFrozenCounterVariation::Group23Var2,
                    EventFrozenCounterVariation::Group23Var5,
                    EventFrozenCounterVariation::Group23Var6,
                ]))
                .deadband(source.u32()),
        ),
        5 => {
            let s_var = source.pick(&[
                StaticAnalogInputVariation::Group30Var1,
                StaticAnalogInputVariation::Group30Var2,
                StaticAnalogInputVariation::Group30Var3,
                StaticAnalogInputVariation::Group30Var4,
                StaticAnalogInputVariation::Group30Var5,
                StaticAnalogInputVariation::Group30Var6,
            ]);

            let e_var = source.pick(&[
                EventAnalogInputVariation::Group32Var1,
                EventAnalogInputVariation::Group32Var2,
                EventAnalogInputVariation::Group32Var3,
                EventAnalogInputVariation::Group32Var4,
                EventAnalogInputVariation::Group32Var5,
                EventAnalogInputVariation::Group32Var6,
                EventAnalogInputVariation::Group32Var7,
                EventAnalogInputVariation::Group32Var8,
            ]);

            AnalogDeadband::new(f64::from_bits(source.u64())).is_ok_and(|deadband| {
                db.add(
                    index,
                    class,
                    AnalogInputConfig::default()
                        .s_var(s_var)
                        .e_var(e_var)
                        .deadband(deadband),
                )
            })
        }
        6 => {
            let s_var = source.pick(&[
                StaticAnalogOutputStatusVariation::Group40Var1,
                StaticAnalogOutputStatusVariation::Group40Var2,
                StaticAnalogOutputStatusVariation::Group40Var3,
                StaticAnalogOutputStatusVariation::Group40Var4,
            ]);

            let e_var = source.pick(&[
                EventAnalogOutputStatusVariation::Group42Var1,
                EventAnalogOutputStatusVariation::Group42Var2,
                EventAnalogOutputStatusVariation::Group42Var3,
                EventAnalogOutputStatusVariation::Group42Var4,
                EventAnalogOutputStatusVariation::Group42Var5,
                EventAnalogOutputStatusVariation::Group42Var6,
                EventAnalogOutputStatusVariation::Group42Var7,
                EventAnalogOutputStatusVariation::Group42Var8,
            ]);

            AnalogDeadband::new(f64::from_bits(source.u64())).is_ok_and(|deadband| {
                db.add(
                    index,
                    class,
                    AnalogOutputStatusConfig::default()
                        .s_var(s_var)
                        .e_var(e_var)
                        .deadband(deadband),
                )
            })
        }
        _ => db.add(index, class, OctetStringConfig::default()),
    };
    black_box(added);
}

pub(super) fn update(db: &mut Database, source: &mut Source) {
    let index = source.u16();
    let info = match source.u8() % 8 {
        0 => db.update(index, &binary_input(source), options(source)),
        1 => db.update(index, &double_bit_binary_input(source), options(source)),
        2 => db.update(index, &binary_output_status(source), options(source)),
        3 => db.update(index, &counter(source), options(source)),
        4 => db.update(index, &frozen_counter(source), options(source)),
        5 => db.update(index, &analog_input(source), options(source)),
        6 => db.update(index, &analog_output_status(source), options(source)),
        _ => match octet_string(source) {
            Some(value) => db.update(index, &value, options(source)),
            None => return,
        },
    };
    black_box(info);
}

pub(super) fn event_buffer_config(source: &mut Source) -> EventBufferConfig {
    EventBufferConfig::no_events()
        .max_class_1(source.u16())
        .max_class_2(source.u16())
        .max_class_3(source.u16())
}

pub(super) fn class_zero_config(source: &mut Source) -> ClassZeroConfig {
    ClassZeroConfig::default()
        .binary(source.bool())
        .double_bit_binary(source.bool())
        .binary_output_status(source.bool())
        .counter(source.bool())
        .frozen_counter(source.bool())
        .analog(source.bool())
        .analog_output_status(source.bool())
        .octet_string(source.bool())
}
