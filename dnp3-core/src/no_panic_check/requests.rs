// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A master's requests, other than for files, drawn from the input

use core::hint::black_box;

use super::app::attr::AttrSet;
use super::app::control::*;
use super::app::{EventClasses, FreezeInterval, Timestamp, Variation};
use super::attributes::attribute;
use super::input::Source;
use super::master::{
    Classes, CommandBuilder, CommandHeaders, CommandSupport, DeadBandHeader, ReadRequest, Request,
};

/// Any variation: the compiler can't know which
fn variation() -> Variation {
    black_box(Variation::Group0(0))
}

pub(super) fn event_classes(source: &mut Source) -> EventClasses {
    EventClasses::new(source.bool(), source.bool(), source.bool())
}

pub(super) fn classes(source: &mut Source) -> Classes {
    Classes::new(source.bool(), event_classes(source))
}

pub(super) fn read(source: &mut Source) -> ReadRequest {
    let len = source.len();
    (0..len).fold(ReadRequest::new(), |request, _| {
        let variation = variation();
        match source.u8() % 7 {
            0 => request.add_all_objects(variation),
            1 => request.add_one_byte_range(variation, source.u8(), source.u8()),
            2 => request.add_two_byte_range(variation, source.u16(), source.u16()),
            3 => request.add_one_byte_limited_count(variation, source.u8()),
            4 => request.add_two_byte_limited_count(variation, source.u16()),
            5 => request.add_device_attribute(source.u8(), AttrSet::new(source.u8())),
            _ => request.add_classes(classes(source)),
        }
    })
}

pub(super) fn request(source: &mut Source) -> Request {
    let len = source.len();
    (0..len).fold(Request::new(), |request, _| {
        let variation = variation();
        match source.u8() % 7 {
            0 => request.add_all_objects(variation),
            1 => request.add_one_byte_range(variation, source.u8(), source.u8()),
            2 => request.add_two_byte_range(variation, source.u16(), source.u16()),
            3 => request.add_one_byte_limited_count(variation, source.u8()),
            4 => request.add_two_byte_limited_count(variation, source.u16()),
            5 => request.add_freeze_interval(FreezeInterval::new(
                Timestamp::new(source.u64()),
                source.u32(),
            )),
            _ => request.add_attribute(attribute(source)),
        }
    })
}

/// a control code with each field defined or not, including the undefined values that alias a
/// defined one, which `ControlCode::from` never produces
fn control_code(source: &mut Source) -> ControlCode {
    let tcc = source.u8();
    let op_type = source.u8();
    ControlCode {
        tcc: if source.bool() {
            TripCloseCode::from(tcc)
        } else {
            TripCloseCode::Unknown(tcc)
        },
        clear: source.bool(),
        queue: source.bool(),
        op_type: if source.bool() {
            OpType::from(op_type)
        } else {
            OpType::Unknown(op_type)
        },
    }
}

/// a status with any value, including the undefined values that alias a defined one, which
/// `CommandStatus::from` never produces
fn status(source: &mut Source) -> CommandStatus {
    let value = source.u8();
    if source.bool() {
        CommandStatus::from(value)
    } else {
        CommandStatus::Unknown(value)
    }
}

/// add `command` with an 8 or 16-bit index
fn add<T>(builder: &mut CommandBuilder, source: &mut Source, command: T)
where
    CommandBuilder: CommandSupport<T>,
{
    if source.bool() {
        builder.add_u8(command, source.u8());
    } else {
        builder.add_u16(command, source.u16());
    }
}

pub(super) fn commands(source: &mut Source) -> CommandHeaders {
    let mut builder = CommandBuilder::new();
    let len = source.len();
    for _ in 0..len {
        match source.u8() % 6 {
            0 => {
                let command = Group12Var1 {
                    code: control_code(source),
                    count: source.u8(),
                    on_time: source.u32(),
                    off_time: source.u32(),
                    status: status(source),
                };
                add(&mut builder, source, command);
            }
            1 => {
                let command = Group41Var1 {
                    value: source.u32().cast_signed(),
                    status: status(source),
                };
                add(&mut builder, source, command);
            }
            2 => {
                let command = Group41Var2 {
                    value: source.u16().cast_signed(),
                    status: status(source),
                };
                add(&mut builder, source, command);
            }
            3 => {
                let command = Group41Var3 {
                    value: f32::from_bits(source.u32()),
                    status: status(source),
                };
                add(&mut builder, source, command);
            }
            4 => {
                let command = Group41Var4 {
                    value: f64::from_bits(source.u64()),
                    status: status(source),
                };
                add(&mut builder, source, command);
            }
            _ => builder.finish_header(),
        }
    }
    builder.build()
}

pub(super) fn dead_band_header(source: &mut Source) -> DeadBandHeader {
    match source.u8() % 6 {
        0 => DeadBandHeader::group34_var1_u8(source.many(|x| (x.u8(), x.u16()))),
        1 => DeadBandHeader::group34_var1_u16(source.many(|x| (x.u16(), x.u16()))),
        2 => DeadBandHeader::group34_var2_u8(source.many(|x| (x.u8(), x.u32()))),
        3 => DeadBandHeader::group34_var2_u16(source.many(|x| (x.u16(), x.u32()))),
        4 => DeadBandHeader::group34_var3_u8(source.many(|x| (x.u8(), f32::from_bits(x.u32())))),
        _ => DeadBandHeader::group34_var3_u16(source.many(|x| (x.u16(), f32::from_bits(x.u32())))),
    }
}
