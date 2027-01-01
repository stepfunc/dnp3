// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What the outstation does with the attributes it holds and the ones it's sent

use alloc::string::ToString;

use crate::app::attr::{
    AttrDataType, AttrProp, AttrSequence, AttrValue, Attribute, OwnedAttrValue, OwnedAttribute,
};

impl AttrProp {
    /// The properties' byte in a list of attribute variations
    pub(crate) fn to_u8(self) -> u8 {
        self.is_writable().into()
    }
}

impl AttrValue<'_> {
    pub(crate) fn to_owned(self) -> Option<OwnedAttrValue> {
        let attr = match self {
            AttrValue::VisibleString(x) => OwnedAttrValue::VisibleString(x.to_string()),
            AttrValue::UnsignedInt(x) => OwnedAttrValue::UnsignedInt(x),
            AttrValue::SignedInt(x) => OwnedAttrValue::SignedInt(x),
            AttrValue::FloatingPoint(x) => OwnedAttrValue::FloatingPoint(x),
            AttrValue::OctetString(x) => OwnedAttrValue::OctetString(x.to_vec()),
            AttrValue::Dnp3Time(x) => OwnedAttrValue::Dnp3Time(x),
            AttrValue::BitString(x) => OwnedAttrValue::BitString(x.to_vec()),
            AttrValue::AttrList(_) => return None,
        };

        Some(attr)
    }
}

impl OwnedAttrValue {
    pub(crate) fn data_type(&self) -> AttrDataType {
        self.view().data_type()
    }

    pub(crate) fn view(&self) -> AttrValue<'_> {
        match self {
            OwnedAttrValue::VisibleString(x) => AttrValue::VisibleString(x.as_str()),
            OwnedAttrValue::UnsignedInt(x) => AttrValue::UnsignedInt(*x),
            OwnedAttrValue::SignedInt(x) => AttrValue::SignedInt(*x),
            OwnedAttrValue::FloatingPoint(x) => AttrValue::FloatingPoint(*x),
            OwnedAttrValue::OctetString(x) => AttrValue::OctetString(x.as_slice()),
            OwnedAttrValue::Dnp3Time(x) => AttrValue::Dnp3Time(*x),
            OwnedAttrValue::BitString(x) => AttrValue::BitString(x.as_slice()),
        }
    }
}

impl Attribute<'_> {
    pub(crate) fn to_owned(self) -> Option<OwnedAttribute> {
        let value = self.value.to_owned()?;
        Some(OwnedAttribute {
            set: self.set,
            variation: self.variation,
            value,
        })
    }
}

impl OwnedAttribute {
    pub(crate) fn view(&self) -> Attribute<'_> {
        Attribute {
            set: self.set,
            variation: self.variation,
            value: self.value.view(),
        }
    }
}

impl<'a> AttrSequence<'a> {
    /// The attribute of a header that holds exactly one
    pub(crate) fn single(&self) -> Option<Attribute<'a>> {
        let mut attrs = self.iter();
        let attr = attrs.next()?;
        attrs.next().is_none().then_some(attr)
    }
}
