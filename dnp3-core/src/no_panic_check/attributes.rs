// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Device attributes drawn from the input

use super::app::Timestamp;
use super::app::attr::*;
use super::input::Source;

impl Source<'_> {
    pub(super) fn string(&mut self) -> String {
        String::from_utf8_lossy(&self.bytes()).into_owned()
    }

    pub(super) fn many<T>(&mut self, mut item: impl FnMut(&mut Self) -> T) -> Vec<T> {
        let len = self.len();
        (0..len).map(|_| item(self)).collect()
    }
}

pub(super) fn attr_value(source: &mut Source) -> OwnedAttrValue {
    match source.u8() % 8 {
        0 => OwnedAttrValue::VisibleString(source.string()),
        1 => OwnedAttrValue::UnsignedInt(source.u32()),
        2 => OwnedAttrValue::SignedInt(source.u32().cast_signed()),
        3 => OwnedAttrValue::FloatingPoint(FloatType::F32(f32::from_bits(source.u32()))),
        4 => OwnedAttrValue::FloatingPoint(FloatType::F64(f64::from_bits(source.u64()))),
        5 => OwnedAttrValue::OctetString(source.bytes()),
        6 => OwnedAttrValue::Dnp3Time(Timestamp::new(source.u64())),
        _ => OwnedAttrValue::BitString(source.bytes()),
    }
}

pub(super) fn attribute(source: &mut Source) -> OwnedAttribute {
    let set = if source.bool() {
        AttrSet::Default
    } else {
        AttrSet::new(source.u8())
    };
    OwnedAttribute::new(set, source.u8(), attr_value(source))
}
