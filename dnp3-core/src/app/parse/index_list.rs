// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::count::{CountIterator, CountSequence};
use crate::app::QualifierCode;

/// The indices of a header that names points by an index list, qualifier 0x17 or 0x28, without
/// values: an ASSIGN_CLASS of points (IEEE 1815-2012 4.4.14)
#[derive(Copy, Clone, Debug)]
pub(crate) enum IndexList<'a> {
    /// one-byte indices, qualifier 0x17
    One(CountSequence<'a, u8>),
    /// two-byte indices, qualifier 0x28
    Two(CountSequence<'a, u16>),
}

impl<'a> IndexList<'a> {
    pub(crate) fn qualifier(&self) -> QualifierCode {
        match self {
            Self::One(_) => QualifierCode::CountAndPrefix8,
            Self::Two(_) => QualifierCode::CountAndPrefix16,
        }
    }

    /// The number of indices, each counted every time it appears
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::One(seq) => seq.len(),
            Self::Two(seq) => seq.len(),
        }
    }

    /// The indices in the order of the request
    pub(crate) fn iter(&self) -> IndexListIter<'a> {
        match self {
            Self::One(seq) => IndexListIter::One(seq.iter()),
            Self::Two(seq) => IndexListIter::Two(seq.iter()),
        }
    }
}

/// The indices of an [`IndexList`], widened to `u16`
pub(crate) enum IndexListIter<'a> {
    One(CountIterator<'a, u8>),
    Two(CountIterator<'a, u16>),
}

impl Iterator for IndexListIter<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        match self {
            Self::One(iter) => iter.next().map(u16::from),
            Self::Two(iter) => iter.next(),
        }
    }
}
