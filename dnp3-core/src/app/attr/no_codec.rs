// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Stands in for the codec in a build without device attributes: a header of attributes is one of
//! an object the parser doesn't know, so a sequence of attributes never exists

use core::fmt::Formatter;
use core::marker::PhantomData;

use scursor::ReadCursor;

use super::{AttrSet, Attribute};
use crate::app::parse::range::Range;
use crate::app::parse::traits::Index;
use crate::app::{ObjectParseError, Variation};

/// Whether the parser knows the objects of `variation`, which it doesn't if they're attributes
pub(crate) fn is_known(variation: Variation) -> bool {
    !matches!(variation, Variation::Group0(_) | Variation::Group0Var254)
}

/// An error in a header of attributes, which the parser never looks for
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AttrParseError {
    #[error("Attribute count {0} != 1")]
    CountNotOne(usize),
}

impl AttrSet {
    pub(crate) fn from_range(_range: Range) -> Result<Self, AttrParseError> {
        Ok(Self::Default)
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct AttrSequence<'a> {
    never: !,
    bytes: PhantomData<&'a [u8]>,
}

impl<'a> AttrSequence<'a> {
    pub(crate) fn parse_from_range(
        variation: u8,
        _range: Range,
        _cursor: &mut ReadCursor<'a>,
    ) -> Result<Self, ObjectParseError> {
        Err(ObjectParseError::UnknownGroupVariation(0, variation))
    }

    pub(crate) fn parse_prefixed<I: Index>(
        variation: u8,
        _count: u16,
        _cursor: &mut ReadCursor<'a>,
    ) -> Result<Self, ObjectParseError> {
        Err(ObjectParseError::UnknownGroupVariation(0, variation))
    }

    pub(crate) fn variation(&self) -> Variation {
        self.never
    }

    pub(crate) fn iter(&self) -> core::iter::Empty<Attribute<'a>> {
        self.never
    }

    pub(crate) fn format(&self, _f: &mut Formatter) -> core::fmt::Result {
        self.never
    }
}
