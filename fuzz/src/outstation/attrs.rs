// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The device attributes each outstation defines, some of them writable, and those it may define
//! later

use dnp3_core::app::attr::{
    var, AttrProp, AttrSet, AttrValue, FloatType, OwnedAttrValue, OwnedAttribute,
};
use dnp3_core::app::Timestamp;
use dnp3_core::outstation::database::{AttrDefErrorKind, Database};

use super::case::{cut, cut_str, AttrValueCase};

/// An attribute an outstation defines
#[derive(Copy, Clone, Debug)]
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

/// The set and variation of the attributes an operation may define after the others: new ones of
/// a private set and of new sets, those of [`ATTRS`] in private sets, and reserved variations.
/// The default set is left out, whose types and writable attributes the core knows, so the
/// harness knows the result of each definition
pub(crate) const DEFINABLE: [(u8, u8); 12] = [
    (1, 8),
    (1, 253),
    (2, 2),
    (3, 1),
    (3, 2),
    (200, 1),
    (1, 1),
    (1, 6),
    (2, 1),
    (1, 0),
    (3, var::ALL_ATTRIBUTES_REQUEST),
    (2, var::LIST_OF_ATTRIBUTE_VARIATIONS),
];

/// The set and variation of the attribute `which` picks from [`ATTRS`] and [`DEFINABLE`]
pub(crate) fn address(which: u8) -> (u8, u8) {
    let which = usize::from(which) % (ATTRS.len() + DEFINABLE.len());
    match ATTRS.get(which) {
        Some(attr) => (attr.set, attr.variation),
        None => DEFINABLE[which - ATTRS.len()],
    }
}

/// The attributes an outstation defines: those of [`ATTRS`] and those it was told to define
/// since
pub(crate) struct Attrs(Vec<Defined>);

impl Default for Attrs {
    fn default() -> Self {
        Self(ATTRS.to_vec())
    }
}

impl Attrs {
    /// The attribute in `set` with `variation`, if it's defined
    pub(crate) fn find(&self, set: AttrSet, variation: u8) -> Option<&Defined> {
        self.0
            .iter()
            .find(|x| AttrSet::new(x.set) == set && x.variation == variation)
    }

    /// Define the attribute of [`DEFINABLE`] that `which` picks in `database`, with `value`,
    /// unless it's [`AttrValueCase::Other`], returning its set and variation if it's defined.
    /// ORACLE: the database refuses a reserved variation as reserved, one already defined as
    /// such, and defines the others
    pub(crate) fn define(
        &mut self,
        database: &mut Database,
        which: u8,
        writable: bool,
        value: &AttrValueCase,
    ) -> Option<(u8, u8)> {
        let (set, variation) = DEFINABLE[usize::from(which) % DEFINABLE.len()];
        let (value, kind) = owned(value)?;
        let prop = if writable {
            AttrProp::writable()
        } else {
            AttrProp::default()
        };
        let expected = if RESERVED.contains(&variation) {
            Err(AttrDefErrorKind::ReservedVariation)
        } else if self.find(AttrSet::new(set), variation).is_some() {
            Err(AttrDefErrorKind::AlreadyDefined)
        } else {
            Ok(())
        };
        let attr = OwnedAttribute::new(AttrSet::new(set), variation, value);
        let result = database.define_attr(prop, attr).map_err(|x| x.kind());
        assert_eq!(
            result, expected,
            "a definition of attribute {set} {variation}"
        );
        result.ok()?;
        self.0.push(Defined::new(set, variation, writable, kind));
        Some((set, variation))
    }
}

/// The variations that name a request or a list rather than an attribute
const RESERVED: [u8; 3] = [
    0,
    var::ALL_ATTRIBUTES_REQUEST,
    var::LIST_OF_ATTRIBUTE_VARIATIONS,
];

/// The value `value` defines, no longer than a READ can return, and its type, unless it's
/// [`AttrValueCase::Other`]
fn owned(value: &AttrValueCase) -> Option<(OwnedAttrValue, Kind)> {
    let owned = match value {
        AttrValueCase::VisibleString(x) => (
            OwnedAttrValue::VisibleString(cut_str(x).to_string()),
            Kind::VisibleString,
        ),
        AttrValueCase::UnsignedInt(x) => (OwnedAttrValue::UnsignedInt(*x), Kind::UnsignedInt),
        AttrValueCase::SignedInt(x) => (OwnedAttrValue::SignedInt(*x), Kind::SignedInt),
        AttrValueCase::Float32(x) => {
            let value = OwnedAttrValue::FloatingPoint(FloatType::F32(*x));
            (value, Kind::Float)
        }
        AttrValueCase::Float64(x) => {
            let value = OwnedAttrValue::FloatingPoint(FloatType::F64(*x));
            (value, Kind::Float)
        }
        AttrValueCase::OctetString(x) => (
            OwnedAttrValue::OctetString(cut(x).to_vec()),
            Kind::OctetString,
        ),
        AttrValueCase::BitString(x) => {
            (OwnedAttrValue::BitString(cut(x).to_vec()), Kind::BitString)
        }
        AttrValueCase::Time(x) => {
            let value = OwnedAttrValue::Dnp3Time(Timestamp::new(*x));
            (value, Kind::Time)
        }
        AttrValueCase::Other(..) => return None,
    };
    Some(owned)
}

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
