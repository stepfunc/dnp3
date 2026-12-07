// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::{AttrSet, BadAttribute, TypeError};

/// Errors that can occur when manipulating attributes
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AttrDefError(pub(crate) AttrDefErrorDetail);

/// What kind of [`AttrDefError`] occurred
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AttrDefErrorKind {
    /// The attribute is already defined
    AlreadyDefined,
    /// The attribute doesn't have the type expected for set 0
    BadType,
    /// The variation is reserved and can't be defined
    ReservedVariation,
    /// The attribute isn't writable
    NotWritable,
    /// The attribute's value can't be encoded
    BadValue,
}

impl AttrDefError {
    /// What kind of error this is
    pub fn kind(&self) -> AttrDefErrorKind {
        match self.0 {
            AttrDefErrorDetail::AlreadyDefined => AttrDefErrorKind::AlreadyDefined,
            AttrDefErrorDetail::BadType(_) => AttrDefErrorKind::BadType,
            AttrDefErrorDetail::ReservedVariation(_) => AttrDefErrorKind::ReservedVariation,
            AttrDefErrorDetail::NotWritable(_, _) => AttrDefErrorKind::NotWritable,
            AttrDefErrorDetail::BadValue(_) => AttrDefErrorKind::BadValue,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AttrDefErrorDetail {
    /// The attribute is already defined
    #[error("The requested attribute is already defined")]
    AlreadyDefined,
    /// The attribute does not match the type expected for set 0
    #[error("{0}")]
    BadType(TypeError),
    /// The variation is reserved (0, 254 or 255) and cannot be defined, written, or retrieved
    #[error("Reserved variation cannot be defined: {0}")]
    ReservedVariation(u8),
    /// The attribute is not writable
    #[error("Attribute with set = {0:?} and var = {1} cannot be written")]
    NotWritable(AttrSet, u8),
    /// The attribute value cannot be encoded, e.g. a string longer than 255 bytes
    #[error("{0}")]
    BadValue(BadAttribute),
}

impl From<TypeError> for AttrDefErrorDetail {
    fn from(value: TypeError) -> Self {
        Self::BadType(value)
    }
}

impl From<BadAttribute> for AttrDefErrorDetail {
    fn from(value: BadAttribute) -> Self {
        Self::BadValue(value)
    }
}

impl From<AttrDefErrorDetail> for AttrDefError {
    fn from(kind: AttrDefErrorDetail) -> Self {
        Self(kind)
    }
}
