// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The object headers of the responses the harness sends, encoded here from the layouts of the
//! variations, each with the values a read handler should see if the master delivers them

use dnp3_core::app::Variation;

use super::case::{AttrType, Object, Qualifier};
use super::ledger::{AttrData, Data, Expected, Fragment, Info, TimeCheck};

/// What a measurement reports
#[derive(Copy, Clone)]
enum Kind {
    Binary,
    DoubleBit,
    OutputStatus,
    Counter,
    FrozenCounter,
    Analog,
    FrozenAnalog,
    AnalogOutput,
    BinaryCommand,
    AnalogCommand,
    DeadBand,
    Unsigned,
}

/// The value of a measurement on the wire, after its flags if it has them
#[derive(Copy, Clone)]
enum Value {
    /// the state is in the flags
    InFlags,
    /// one bit per value, in a packed range
    Packed1,
    /// two bits per value, in a packed range
    Packed2,
    U8,
    U16,
    U32,
    I16,
    I32,
    F32,
    F64,
}

impl Value {
    fn size(self) -> usize {
        match self {
            Self::InFlags | Self::Packed1 | Self::Packed2 => 0,
            Self::U8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 | Self::F32 => 4,
            Self::F64 => 8,
        }
    }

    /// The value in `bytes`, which has [`Self::size`] of them
    fn read(self, bytes: &[u8], kind: Kind) -> Data {
        let float = matches!(
            kind,
            Kind::Analog
                | Kind::FrozenAnalog
                | Kind::AnalogOutput
                | Kind::AnalogCommand
                | Kind::DeadBand
        );
        let integer = |value: i64| {
            if float {
                // a dead-band in an integer variation is reported as that integer
                if matches!(kind, Kind::DeadBand) {
                    Data::Number(value.cast_unsigned())
                } else {
                    Data::float(value as f64)
                }
            } else {
                Data::Number(value.cast_unsigned())
            }
        };
        match self {
            Self::InFlags | Self::Packed1 | Self::Packed2 => unreachable!("no value bytes"),
            Self::U8 => integer(i64::from(bytes[0])),
            Self::U16 => integer(i64::from(u16::from_le_bytes([bytes[0], bytes[1]]))),
            Self::U32 => integer(i64::from(u32::from_le_bytes(bytes.try_into().unwrap()))),
            Self::I16 => integer(i64::from(i16::from_le_bytes([bytes[0], bytes[1]]))),
            Self::I32 => integer(i64::from(i32::from_le_bytes(bytes.try_into().unwrap()))),
            Self::F32 => Data::float(f64::from(f32::from_le_bytes(bytes.try_into().unwrap()))),
            Self::F64 => Data::float(f64::from_le_bytes(bytes.try_into().unwrap())),
        }
    }
}

/// Where a measurement's time is
#[derive(Copy, Clone)]
enum TimeLayout {
    None,
    /// six bytes of absolute time
    Absolute,
    /// two bytes of time relative to a common time of occurrence
    Relative,
}

/// A variation the master extracts
#[derive(Copy, Clone)]
struct Spec {
    variation: Variation,
    group: u8,
    var: u8,
    kind: Kind,
    /// whether the value begins with a byte of flags, or of status for a command event
    flags: bool,
    value: Value,
    time: TimeLayout,
    /// whether it's an event, sent with index prefixes rather than in a range
    event: bool,
}

impl Spec {
    const fn new(
        variation: Variation,
        (group, var): (u8, u8),
        kind: Kind,
        flags: bool,
        value: Value,
        time: TimeLayout,
        event: bool,
    ) -> Self {
        Self {
            variation,
            group,
            var,
            kind,
            flags,
            value,
            time,
            event,
        }
    }

    /// The bytes of one value, or 0 for a packed one
    fn size(&self) -> usize {
        let time = match self.time {
            TimeLayout::None => 0,
            TimeLayout::Absolute => 6,
            TimeLayout::Relative => 2,
        };
        usize::from(self.flags) + self.value.size() + time
    }

    /// The header information of a header of this variation with `qualifier`
    fn info(&self, qualifier: Qualifier) -> Info {
        Info {
            qualifier: qualifier.code(),
            event: self.event,
            // the status that begins an analog command event isn't flags
            flags: self.flags && !matches!(self.kind, Kind::AnalogCommand),
        }
    }

    /// What a handler should see of the value in `bytes`, in a header with `qualifier`
    fn expected(&self, index: u16, bytes: &[u8], qualifier: Qualifier) -> Expected {
        let (flags, rest) = if self.flags {
            (Some(bytes[0]), &bytes[1..])
        } else {
            (None, bytes)
        };
        let (value, time) = rest.split_at(self.value.size());
        let data = match (self.value, self.kind) {
            (Value::InFlags, Kind::DoubleBit) => Data::Number(u64::from(bytes[0] >> 6)),
            (Value::InFlags, Kind::BinaryCommand) => Data::Number(u64::from(bytes[0])),
            (Value::InFlags, _) => Data::Number(u64::from(bytes[0] >> 7)),
            (layout, kind) => layout.read(value, kind),
        };
        let time = match self.time {
            TimeLayout::None => TimeCheck::Absent,
            TimeLayout::Absolute => TimeCheck::Absolute(u48(time)),
            TimeLayout::Relative => TimeCheck::Unchecked,
        };
        let flags = match self.kind {
            // the state and status of a command event are its value
            Kind::BinaryCommand => None,
            _ => flags,
        };
        Expected {
            variation: self.variation,
            index,
            data,
            flags,
            time,
            info: Some(self.info(qualifier)),
        }
    }
}

fn u48(bytes: &[u8]) -> u64 {
    let mut le = [0; 8];
    le[..6].copy_from_slice(&bytes[..6]);
    u64::from_le_bytes(le)
}

use Kind::*;
use TimeLayout::{Absolute as Abs, None as NoTime, Relative as Rel};
use Value::*;

/// The variations the master extracts, by their layouts
#[rustfmt::skip]
const SPECS: &[Spec] = &[
    Spec::new(Variation::Group1Var1, (1, 1), Binary, false, Packed1, NoTime, false),
    Spec::new(Variation::Group1Var2, (1, 2), Binary, true, InFlags, NoTime, false),
    Spec::new(Variation::Group2Var1, (2, 1), Binary, true, InFlags, NoTime, true),
    Spec::new(Variation::Group2Var2, (2, 2), Binary, true, InFlags, Abs, true),
    Spec::new(Variation::Group2Var3, (2, 3), Binary, true, InFlags, Rel, true),
    Spec::new(Variation::Group3Var1, (3, 1), DoubleBit, false, Packed2, NoTime, false),
    Spec::new(Variation::Group3Var2, (3, 2), DoubleBit, true, InFlags, NoTime, false),
    Spec::new(Variation::Group4Var1, (4, 1), DoubleBit, true, InFlags, NoTime, true),
    Spec::new(Variation::Group4Var2, (4, 2), DoubleBit, true, InFlags, Abs, true),
    Spec::new(Variation::Group4Var3, (4, 3), DoubleBit, true, InFlags, Rel, true),
    Spec::new(Variation::Group10Var1, (10, 1), OutputStatus, false, Packed1, NoTime, false),
    Spec::new(Variation::Group10Var2, (10, 2), OutputStatus, true, InFlags, NoTime, false),
    Spec::new(Variation::Group11Var1, (11, 1), OutputStatus, true, InFlags, NoTime, true),
    Spec::new(Variation::Group11Var2, (11, 2), OutputStatus, true, InFlags, Abs, true),
    Spec::new(Variation::Group13Var1, (13, 1), BinaryCommand, true, InFlags, NoTime, true),
    Spec::new(Variation::Group13Var2, (13, 2), BinaryCommand, true, InFlags, Abs, true),
    Spec::new(Variation::Group20Var1, (20, 1), Counter, true, U32, NoTime, false),
    Spec::new(Variation::Group20Var2, (20, 2), Counter, true, U16, NoTime, false),
    Spec::new(Variation::Group20Var5, (20, 5), Counter, false, U32, NoTime, false),
    Spec::new(Variation::Group20Var6, (20, 6), Counter, false, U16, NoTime, false),
    Spec::new(Variation::Group21Var1, (21, 1), FrozenCounter, true, U32, NoTime, false),
    Spec::new(Variation::Group21Var2, (21, 2), FrozenCounter, true, U16, NoTime, false),
    Spec::new(Variation::Group21Var5, (21, 5), FrozenCounter, true, U32, Abs, false),
    Spec::new(Variation::Group21Var6, (21, 6), FrozenCounter, true, U16, Abs, false),
    Spec::new(Variation::Group21Var9, (21, 9), FrozenCounter, false, U32, NoTime, false),
    Spec::new(Variation::Group21Var10, (21, 10), FrozenCounter, false, U16, NoTime, false),
    Spec::new(Variation::Group22Var1, (22, 1), Counter, true, U32, NoTime, true),
    Spec::new(Variation::Group22Var2, (22, 2), Counter, true, U16, NoTime, true),
    Spec::new(Variation::Group22Var5, (22, 5), Counter, true, U32, Abs, true),
    Spec::new(Variation::Group22Var6, (22, 6), Counter, true, U16, Abs, true),
    Spec::new(Variation::Group23Var1, (23, 1), FrozenCounter, true, U32, NoTime, true),
    Spec::new(Variation::Group23Var2, (23, 2), FrozenCounter, true, U16, NoTime, true),
    Spec::new(Variation::Group23Var5, (23, 5), FrozenCounter, true, U32, Abs, true),
    Spec::new(Variation::Group23Var6, (23, 6), FrozenCounter, true, U16, Abs, true),
    Spec::new(Variation::Group30Var1, (30, 1), Analog, true, I32, NoTime, false),
    Spec::new(Variation::Group30Var2, (30, 2), Analog, true, I16, NoTime, false),
    Spec::new(Variation::Group30Var3, (30, 3), Analog, false, I32, NoTime, false),
    Spec::new(Variation::Group30Var4, (30, 4), Analog, false, I16, NoTime, false),
    Spec::new(Variation::Group30Var5, (30, 5), Analog, true, F32, NoTime, false),
    Spec::new(Variation::Group30Var6, (30, 6), Analog, true, F64, NoTime, false),
    Spec::new(Variation::Group31Var1, (31, 1), FrozenAnalog, true, I32, NoTime, false),
    Spec::new(Variation::Group31Var2, (31, 2), FrozenAnalog, true, I16, NoTime, false),
    Spec::new(Variation::Group31Var3, (31, 3), FrozenAnalog, true, I32, Abs, false),
    Spec::new(Variation::Group31Var4, (31, 4), FrozenAnalog, true, I16, Abs, false),
    Spec::new(Variation::Group31Var5, (31, 5), FrozenAnalog, false, I32, NoTime, false),
    Spec::new(Variation::Group31Var6, (31, 6), FrozenAnalog, false, I16, NoTime, false),
    Spec::new(Variation::Group31Var7, (31, 7), FrozenAnalog, true, F32, NoTime, false),
    Spec::new(Variation::Group31Var8, (31, 8), FrozenAnalog, true, F64, NoTime, false),
    Spec::new(Variation::Group32Var1, (32, 1), Analog, true, I32, NoTime, true),
    Spec::new(Variation::Group32Var2, (32, 2), Analog, true, I16, NoTime, true),
    Spec::new(Variation::Group32Var3, (32, 3), Analog, true, I32, Abs, true),
    Spec::new(Variation::Group32Var4, (32, 4), Analog, true, I16, Abs, true),
    Spec::new(Variation::Group32Var5, (32, 5), Analog, true, F32, NoTime, true),
    Spec::new(Variation::Group32Var6, (32, 6), Analog, true, F64, NoTime, true),
    Spec::new(Variation::Group32Var7, (32, 7), Analog, true, F32, Abs, true),
    Spec::new(Variation::Group32Var8, (32, 8), Analog, true, F64, Abs, true),
    Spec::new(Variation::Group33Var1, (33, 1), FrozenAnalog, true, I32, NoTime, true),
    Spec::new(Variation::Group33Var2, (33, 2), FrozenAnalog, true, I16, NoTime, true),
    Spec::new(Variation::Group33Var3, (33, 3), FrozenAnalog, true, I32, Abs, true),
    Spec::new(Variation::Group33Var4, (33, 4), FrozenAnalog, true, I16, Abs, true),
    Spec::new(Variation::Group33Var5, (33, 5), FrozenAnalog, true, F32, NoTime, true),
    Spec::new(Variation::Group33Var6, (33, 6), FrozenAnalog, true, F64, NoTime, true),
    Spec::new(Variation::Group33Var7, (33, 7), FrozenAnalog, true, F32, Abs, true),
    Spec::new(Variation::Group33Var8, (33, 8), FrozenAnalog, true, F64, Abs, true),
    Spec::new(Variation::Group34Var1, (34, 1), DeadBand, false, U16, NoTime, false),
    Spec::new(Variation::Group34Var2, (34, 2), DeadBand, false, U32, NoTime, false),
    Spec::new(Variation::Group34Var3, (34, 3), DeadBand, false, F32, NoTime, false),
    Spec::new(Variation::Group40Var1, (40, 1), AnalogOutput, true, I32, NoTime, false),
    Spec::new(Variation::Group40Var2, (40, 2), AnalogOutput, true, I16, NoTime, false),
    Spec::new(Variation::Group40Var3, (40, 3), AnalogOutput, true, F32, NoTime, false),
    Spec::new(Variation::Group40Var4, (40, 4), AnalogOutput, true, F64, NoTime, false),
    Spec::new(Variation::Group42Var1, (42, 1), AnalogOutput, true, I32, NoTime, true),
    Spec::new(Variation::Group42Var2, (42, 2), AnalogOutput, true, I16, NoTime, true),
    Spec::new(Variation::Group42Var3, (42, 3), AnalogOutput, true, I32, Abs, true),
    Spec::new(Variation::Group42Var4, (42, 4), AnalogOutput, true, I16, Abs, true),
    Spec::new(Variation::Group42Var5, (42, 5), AnalogOutput, true, F32, NoTime, true),
    Spec::new(Variation::Group42Var6, (42, 6), AnalogOutput, true, F64, NoTime, true),
    Spec::new(Variation::Group42Var7, (42, 7), AnalogOutput, true, F32, Abs, true),
    Spec::new(Variation::Group42Var8, (42, 8), AnalogOutput, true, F64, Abs, true),
    Spec::new(Variation::Group43Var1, (43, 1), AnalogCommand, true, I32, NoTime, true),
    Spec::new(Variation::Group43Var2, (43, 2), AnalogCommand, true, I16, NoTime, true),
    Spec::new(Variation::Group43Var3, (43, 3), AnalogCommand, true, I32, Abs, true),
    Spec::new(Variation::Group43Var4, (43, 4), AnalogCommand, true, I16, Abs, true),
    Spec::new(Variation::Group43Var5, (43, 5), AnalogCommand, true, F32, NoTime, true),
    Spec::new(Variation::Group43Var6, (43, 6), AnalogCommand, true, F64, NoTime, true),
    Spec::new(Variation::Group43Var7, (43, 7), AnalogCommand, true, F32, Abs, true),
    Spec::new(Variation::Group43Var8, (43, 8), AnalogCommand, true, F64, Abs, true),
    Spec::new(Variation::Group102Var1, (102, 1), Unsigned, false, U8, NoTime, false),
];

/// Append the object header `object` to `out`, and to `fragment` the values a handler should
/// see of it
pub(crate) fn encode(object: &Object, out: &mut Vec<u8>, fragment: &mut Fragment) {
    match object {
        Object::Measurements {
            variation,
            qualifier,
            start,
            count,
            data,
        } => {
            let spec = &SPECS[usize::from(*variation) % SPECS.len()];
            let usual = if spec.event {
                Qualifier::Prefix16
            } else {
                Qualifier::Range16
            };
            let qualifier = qualifier.unwrap_or(usual);
            let header = Header {
                spec,
                qualifier,
                // the master may reject a variation with another qualifier
                required: qualifier == usual,
            };
            header.encode(*start, *count, data, out, fragment);
        }
        Object::Cto { synchronized, time } => {
            let var = if *synchronized { 1 } else { 2 };
            out.extend_from_slice(&[51, var, 0x07, 1]);
            out.extend_from_slice(&time.to_le_bytes()[..6]);
        }
        Object::AbsoluteTime(time) => {
            out.extend_from_slice(&[50, 1, 0x07, 1]);
            out.extend_from_slice(&time.to_le_bytes()[..6]);
            fragment.value(Expected {
                variation: Variation::Group50Var1,
                index: 0,
                data: Data::Number(time & 0xFFFF_FFFF_FFFF),
                flags: None,
                time: TimeCheck::Absent,
                info: None,
            });
        }
        Object::TimeDelay { fine, value } => time_delay(*fine, *value, out),
        Object::OctetString {
            event,
            index,
            value,
        } => {
            let value = &value[..value.len().min(255)];
            let length = u8::try_from(value.len()).expect("at most 255");
            let variation = if *event {
                out.extend_from_slice(&[111, length, 0x28, 1, 0]);
                out.extend_from_slice(&index.to_le_bytes());
                Variation::Group111(length)
            } else {
                out.extend_from_slice(&[110, length, 0x01]);
                out.extend_from_slice(&index.to_le_bytes());
                out.extend_from_slice(&index.to_le_bytes());
                Variation::Group110(length)
            };
            out.extend_from_slice(value);
            fragment.value(Expected {
                variation,
                index: *index,
                data: Data::Bytes(value.to_vec()),
                flags: None,
                time: TimeCheck::Absent,
                info: None,
            });
        }
        Object::Attribute {
            variation,
            set,
            data_type,
            value,
        } => {
            let value = &value[..value.len().min(255)];
            let code = data_type.code();
            out.extend_from_slice(&[0, *variation, 0x00, *set, *set, code]);
            out.push(u8::try_from(value.len()).expect("at most 255"));
            out.extend_from_slice(value);
            if code == 255 {
                // an extended attribute list's length octet counts from 256, so its value is 256
                // octets longer
                out.extend_from_slice(&[0; 256]);
            }
            if *variation == 254 {
                // the variation that asks for all attributes carries no value, so what follows
                // its range is parsed as other headers
                fragment.unknown();
                return;
            }
            // the master rejects a value of another type than the default set defines
            fragment.optional(Expected {
                variation: Variation::Group0(*variation),
                index: 0,
                data: Data::Attribute {
                    set: *set,
                    value: attribute(code, value),
                },
                flags: None,
                time: TimeCheck::Absent,
                info: None,
            });
        }
        Object::Indications { start, bits } => {
            out.extend_from_slice(&[80, 1, 0x00, *start, start.wrapping_add(15)]);
            out.extend_from_slice(&bits.to_le_bytes());
        }
        Object::Raw(bytes) => {
            out.extend_from_slice(bytes);
            fragment.unknown();
        }
    }
}

/// Append a time delay: g52v2 in milliseconds if `fine`, or g52v1 in seconds
pub(crate) fn time_delay(fine: bool, value: u16, out: &mut Vec<u8>) {
    let var = if fine { 2 } else { 1 };
    out.extend_from_slice(&[52, var, 0x07, 1]);
    out.extend_from_slice(&value.to_le_bytes());
}

impl AttrType {
    fn code(self) -> u8 {
        match self {
            Self::VisibleString => 1,
            Self::UnsignedInt => 2,
            Self::SignedInt => 3,
            Self::FloatingPoint => 4,
            Self::OctetString => 5,
            Self::BitString => 6,
            Self::Dnp3Time => 7,
            Self::AttrList => 254,
            Self::ExtAttrList => 255,
            Self::Other(code) => code,
        }
    }
}

/// The value of an attribute of the type `code` encoded as `value`, as the master reads it,
/// or `None` if it isn't a valid encoding
fn attribute(code: u8, value: &[u8]) -> Option<AttrData> {
    let int = |value: &[u8]| -> Option<i64> {
        match *value {
            [a] => Some(i64::from(a)),
            [a, b] => Some(i64::from(u16::from_le_bytes([a, b]))),
            [a, b, c, d] => Some(i64::from(u32::from_le_bytes([a, b, c, d]))),
            _ => None,
        }
    };
    let list = |value: &[u8]| -> Option<AttrData> {
        let (pairs, []) = value.as_chunks::<2>() else {
            return None;
        };
        Some(AttrData::List(
            pairs
                .iter()
                .map(|[variation, properties]| (*variation, properties & 1 != 0))
                .collect(),
        ))
    };
    match code {
        1 => std::str::from_utf8(value)
            .ok()
            .map(|x| AttrData::VisibleString(x.as_bytes().to_vec())),
        2 => int(value).map(|x| AttrData::Unsigned(x as u32)),
        3 => {
            // sign-extended from its width
            let width = value.len();
            int(value)
                .map(|x| AttrData::Signed(((x << (64 - 8 * width)) >> (64 - 8 * width)) as i32))
        }
        4 => match *value {
            [a, b, c, d] => Some(AttrData::F32(u32::from_le_bytes([a, b, c, d]))),
            [a, b, c, d, e, f, g, h] => {
                Some(AttrData::F64(u64::from_le_bytes([a, b, c, d, e, f, g, h])))
            }
            _ => None,
        },
        5 => Some(AttrData::OctetString(value.to_vec())),
        6 => Some(AttrData::BitString(value.to_vec())),
        7 => (value.len() == 6).then(|| AttrData::Time(u48(value))),
        254 => list(value),
        // an extended list is 256 octets longer than its length octet says: the zeros the
        // harness appends
        255 => {
            let mut value = value.to_vec();
            value.extend_from_slice(&[0; 256]);
            list(&value)
        }
        _ => None,
    }
}

/// A header of measurements
struct Header<'a> {
    spec: &'a Spec,
    qualifier: Qualifier,
    /// whether the master delivers its values if it delivers the fragment
    required: bool,
}

impl Header<'_> {
    fn value(&self, fragment: &mut Fragment, expected: Expected) {
        if self.required {
            fragment.value(expected);
        } else {
            fragment.optional(expected);
        }
    }

    /// Append the header with `count` values from `start`, taking their bytes from `data`
    fn encode(
        &self,
        start: u16,
        count: u8,
        data: &[u8],
        out: &mut Vec<u8>,
        fragment: &mut Fragment,
    ) {
        let spec = self.spec;
        let qualifier = self.qualifier;
        let mut bytes = data.iter().copied().cycle();
        let mut next = |size: usize| -> Vec<u8> {
            if data.is_empty() {
                vec![0; size]
            } else {
                bytes.by_ref().take(size).collect()
            }
        };
        out.extend_from_slice(&[spec.group, spec.var, qualifier.code()]);
        let count = u16::from(count);
        match qualifier {
            Qualifier::Range8 | Qualifier::Range16 => {
                let (start, count) = if let Qualifier::Range8 = qualifier {
                    let start = start & 0xFF;
                    (start, count.min(256 - start))
                } else {
                    (start, count.min((u16::MAX - start).saturating_add(1)))
                };
                let stop = start.wrapping_add(count).wrapping_sub(1);
                if let Qualifier::Range8 = qualifier {
                    out.extend_from_slice(&[start as u8, stop as u8]);
                } else {
                    out.extend_from_slice(&start.to_le_bytes());
                    out.extend_from_slice(&stop.to_le_bytes());
                }
                if count == 0 {
                    // a stop before the start, unless it wraps to a full range of what follows
                    fragment.unknown();
                    return;
                }
                match spec.value {
                    Value::Packed1 | Value::Packed2 => {
                        let width = if let Value::Packed1 = spec.value {
                            1
                        } else {
                            2
                        };
                        let packed = next((usize::from(count) * width).div_ceil(8));
                        out.extend_from_slice(&packed);
                        for offset in 0..count {
                            let bit = usize::from(offset) * width;
                            let state = (packed[bit / 8] >> (bit % 8)) & ((1 << width) - 1);
                            self.value(
                                fragment,
                                Expected {
                                    variation: spec.variation,
                                    index: start + offset,
                                    data: Data::Number(u64::from(state)),
                                    flags: None,
                                    time: TimeCheck::Absent,
                                    info: Some(spec.info(qualifier)),
                                },
                            );
                        }
                    }
                    _ => {
                        for offset in 0..count {
                            let bytes = next(spec.size());
                            out.extend_from_slice(&bytes);
                            self.value(fragment, spec.expected(start + offset, &bytes, qualifier));
                        }
                    }
                }
            }
            Qualifier::Prefix8 | Qualifier::Prefix16 => {
                let wide = matches!(qualifier, Qualifier::Prefix16);
                if wide {
                    out.extend_from_slice(&count.to_le_bytes());
                } else {
                    out.push(count as u8);
                }
                if spec.size() == 0 && count > 0 {
                    // a packed variation with prefixes isn't a valid header
                    fragment.unknown();
                }
                for offset in 0..count {
                    let index = if wide {
                        let index = start.wrapping_add(offset);
                        out.extend_from_slice(&index.to_le_bytes());
                        index
                    } else {
                        let index = (start as u8).wrapping_add(offset as u8);
                        out.push(index);
                        u16::from(index)
                    };
                    let bytes = next(spec.size().max(1));
                    out.extend_from_slice(&bytes);
                    if spec.size() > 0 {
                        self.value(fragment, spec.expected(index, &bytes, qualifier));
                    }
                }
            }
            Qualifier::Count8 => {
                out.push(count as u8);
                for _ in 0..count {
                    out.extend_from_slice(&next(spec.size().max(1)));
                }
            }
            Qualifier::AllObjects => {}
        }
    }
}

impl Qualifier {
    fn code(self) -> u8 {
        match self {
            Self::Range8 => 0x00,
            Self::Range16 => 0x01,
            Self::Prefix8 => 0x17,
            Self::Prefix16 => 0x28,
            Self::Count8 => 0x07,
            Self::AllObjects => 0x06,
        }
    }
}
