// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The device attributes each outstation defines, some of them writable

use dnp3_core::app::attr::{
    var, AttrProp, AttrSet, AttrValue, FloatType, OwnedAttrValue, OwnedAttribute,
};
use dnp3_core::app::Timestamp;
use dnp3_core::outstation::database::Database;

/// An attribute the outstations define
pub(crate) struct Defined {
    pub(crate) set: u8,
    pub(crate) variation: u8,
    pub(crate) writable: bool,
    pub(crate) kind: Kind,
}

/// The type of an attribute's value
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    VisibleString,
    UnsignedInt,
    SignedInt,
    Float,
    OctetString,
    BitString,
    Time,
}

/// The attributes each outstation defines: in the default set, the ones it allows to be written
/// and others, and in two private sets, one of each type
pub(crate) const ATTRS: [Defined; 12] = [
    Defined::new(0, var::USER_ASSIGNED_LOCATION, true, Kind::VisibleString),
    Defined::new(0, var::USER_ASSIGNED_DEVICE_NAME, true, Kind::VisibleString),
    Defined::new(0, var::DEVICE_MANUFACTURER_NAME, false, Kind::VisibleString),
    Defined::new(
        0,
        var::MAX_BINARY_OUTPUT_PER_REQUEST,
        false,
        Kind::UnsignedInt,
    ),
    Defined::new(1, 1, true, Kind::UnsignedInt),
    Defined::new(1, 2, true, Kind::SignedInt),
    Defined::new(1, 3, true, Kind::Float),
    Defined::new(1, 4, true, Kind::OctetString),
    Defined::new(1, 5, true, Kind::BitString),
    Defined::new(1, 6, true, Kind::Time),
    Defined::new(1, 7, false, Kind::VisibleString),
    Defined::new(2, 1, false, Kind::UnsignedInt),
];

impl Defined {
    const fn new(set: u8, variation: u8, writable: bool, kind: Kind) -> Self {
        Self {
            set,
            variation,
            writable,
            kind,
        }
    }

    fn value(&self) -> OwnedAttrValue {
        match self.kind {
            Kind::VisibleString => OwnedAttrValue::VisibleString("fuzz".to_string()),
            Kind::UnsignedInt => OwnedAttrValue::UnsignedInt(1),
            Kind::SignedInt => OwnedAttrValue::SignedInt(-1),
            Kind::Float => OwnedAttrValue::FloatingPoint(FloatType::F32(1.5)),
            Kind::OctetString => OwnedAttrValue::OctetString(vec![1, 2, 3]),
            Kind::BitString => OwnedAttrValue::BitString(vec![0x81]),
            Kind::Time => OwnedAttrValue::Dnp3Time(Timestamp::new(1)),
        }
    }
}

/// Define the attributes of [`ATTRS`] in `database`
pub(crate) fn define(database: &mut Database) {
    for attr in &ATTRS {
        let prop = if attr.writable {
            AttrProp::writable()
        } else {
            AttrProp::default()
        };
        let value = OwnedAttribute::new(AttrSet::new(attr.set), attr.variation, attr.value());
        database
            .define_attr(prop, value)
            .expect("an attribute the database accepts");
    }
}

/// The attribute of [`ATTRS`] in `set` with `variation`, if there is one
pub(crate) fn find(set: AttrSet, variation: u8) -> Option<&'static Defined> {
    ATTRS
        .iter()
        .find(|x| AttrSet::new(x.set) == set && x.variation == variation)
}

/// The type of `value`, unless it's a list, which no attribute of [`ATTRS`] is
pub(crate) fn kind(value: &AttrValue<'_>) -> Option<Kind> {
    let kind = match value {
        AttrValue::VisibleString(_) => Kind::VisibleString,
        AttrValue::UnsignedInt(_) => Kind::UnsignedInt,
        AttrValue::SignedInt(_) => Kind::SignedInt,
        AttrValue::FloatingPoint(_) => Kind::Float,
        AttrValue::OctetString(_) => Kind::OctetString,
        AttrValue::BitString(_) => Kind::BitString,
        AttrValue::Dnp3Time(_) => Kind::Time,
        AttrValue::AttrList(_) => return None,
    };
    Some(kind)
}
