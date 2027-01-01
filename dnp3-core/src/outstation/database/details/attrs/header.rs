// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::{AttrSet, var};
use crate::app::parse::range::Range;

/// What an attribute header of a READ selects
#[derive(Copy, Clone)]
pub(crate) enum AttrHeader {
    /// what an all-objects header reads in every set
    All(InEverySet),
    /// a variation of the sets that a range names
    Sets { variation: u8, sets: SetRange },
}

impl AttrHeader {
    /// What an all-objects header of `variation` selects, if a READ can ask for it that way
    pub(crate) fn in_every_set(variation: u8) -> Option<Self> {
        InEverySet::get(variation).map(Self::All)
    }

    /// What a header of `variation` with a range selects, if its stop is a set number
    pub(crate) fn in_range(variation: u8, range: Range) -> Option<Self> {
        let sets = SetRange::new(range)?;
        Some(Self::Sets { variation, sets })
    }
}

/// What an all-objects attribute header reads in every set: a READ can ask only for these that
/// way
#[derive(Copy, Clone)]
pub(crate) enum InEverySet {
    /// every attribute (g0v254)
    AllAttributes,
    /// the list of attribute variations (g0v255)
    VariationList,
}

impl InEverySet {
    fn get(variation: u8) -> Option<Self> {
        match variation {
            var::ALL_ATTRIBUTES_REQUEST => Some(Self::AllAttributes),
            var::LIST_OF_ATTRIBUTE_VARIATIONS => Some(Self::VariationList),
            _ => None,
        }
    }
}

/// The attribute sets a range names: a parsed range whose stop is a set number, 0 to 255
#[derive(Copy, Clone)]
pub(crate) struct SetRange {
    first: u8,
    last: u8,
}

impl SetRange {
    /// The sets `range` names, if its stop is a set number
    pub(crate) fn new(range: Range) -> Option<Self> {
        Some(Self {
            first: range.get_start().try_into().ok()?,
            last: range.get_stop().try_into().ok()?,
        })
    }

    /// The sets it names, in order
    pub(crate) fn sets(self) -> impl Iterator<Item = AttrSet> {
        (self.first..=self.last).map(AttrSet::new)
    }
}
