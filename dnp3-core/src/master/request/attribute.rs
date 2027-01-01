// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::general::Request;
use crate::app::attr::{AttrTooLong, AttrWriteError, OwnedAttribute, is_reserved_variation};
use crate::app::format::write::HeaderWriter;
use crate::master::error::{BadEncoding, TaskErrorDetail};

#[cfg_attr(docsrs, doc(cfg(feature = "device-attributes")))]
impl Request {
    /// Add an attribute header that will be encoded using 0x00 - one byte start/stop
    pub fn add_attribute(self, attr: OwnedAttribute) -> Self {
        self.add(AttributeHeader(attr))
    }
}

/// A header that writes one device attribute
#[derive(Clone, Debug)]
pub(super) struct AttributeHeader(OwnedAttribute);

impl AttributeHeader {
    pub(super) fn format(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        Ok(writer.write_attribute(&self.0)?)
    }

    pub(super) fn validate(&self) -> Result<(), BadAttribute> {
        let Self(attr) = self;
        if is_reserved_variation(attr.variation) {
            return Err(BadAttribute::Reserved(attr.variation));
        }
        Ok(attr.value.check_encodable()?)
    }
}

/// Why a device attribute can't be written
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum BadAttribute {
    #[error("{0}")]
    TooLong(#[from] AttrTooLong),
    /// Variation that can't be written as an attribute value: 0 doesn't exist, 254 is the request
    /// for all attributes and 255 is the list of attribute variations, which only an outstation
    /// sends
    #[error(
        "Variation {0} can not be written as a device attribute value (0, 254 and 255 are reserved)"
    )]
    Reserved(u8),
}

impl From<AttrWriteError> for TaskErrorDetail {
    fn from(value: AttrWriteError) -> Self {
        match value {
            AttrWriteError::Cursor => TaskErrorDetail::WriteError,
            AttrWriteError::TooLong(x) => BadEncoding::Attribute(x.into()).into(),
        }
    }
}
