// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Stands in for the attributes of a database in a build without them: a READ or a WRITE of one
//! names an object the outstation doesn't have

use scursor::WriteCursor;

use self::map::{AttrError, SetMap};
use super::WriteProgress;
use crate::app::Iin2;
use crate::app::attr::{AttrSequence, Attribute};
use crate::app::parse::range::Range;

/// What a header of a READ that names attributes selects, which is nothing
#[derive(Copy, Clone)]
pub(crate) struct AttrHeader;

impl AttrHeader {
    pub(crate) fn in_every_set(_variation: u8) -> Option<Self> {
        Some(Self)
    }

    pub(crate) fn in_range(_variation: u8, _range: Range) -> Option<Self> {
        Some(Self)
    }
}

pub(crate) struct AttrHandler(SetMap);

impl AttrHandler {
    pub(crate) const MAX_SELECTED: usize = 0;

    pub(crate) fn new(_max_selected: usize) -> Self {
        Self(SetMap)
    }

    pub(crate) fn get_attr_map(&mut self) -> &mut SetMap {
        &mut self.0
    }

    pub(crate) fn select(&mut self, _header: AttrHeader) -> Iin2 {
        AttrError.into()
    }

    pub(crate) fn log_refused(&self) {}

    pub(crate) fn write(&mut self, _cursor: &mut WriteCursor) -> WriteProgress {
        WriteProgress::Complete
    }

    pub(crate) fn reset(&mut self) {}
}

impl<'a> AttrSequence<'a> {
    pub(crate) fn single(&self) -> Option<Attribute<'a>> {
        self.iter().next()
    }
}

pub(crate) mod map {
    use super::*;

    pub(crate) struct SetMap;

    impl SetMap {
        pub(crate) fn can_write(&mut self, _attr: Attribute) -> Result<(), AttrError> {
            Err(AttrError)
        }

        pub(crate) fn write(&mut self, _attr: Attribute) -> Result<(), AttrError> {
            Err(AttrError)
        }
    }

    #[derive(Copy, Clone, Debug, thiserror::Error)]
    #[error("This build has no device attributes")]
    pub(crate) struct AttrError;

    impl From<AttrError> for Iin2 {
        fn from(_: AttrError) -> Self {
            Iin2::OBJECT_UNKNOWN
        }
    }
}
