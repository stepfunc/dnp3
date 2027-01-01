// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Test support shared by the parsed sequences

use proptest::prelude::*;

use crate::app::header::ControlField;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::ParsedFragment;
use crate::app::sequence::Sequence;

/// a start and stop up to 32 indices apart, with the top of the index space more likely
pub(crate) fn start_stop() -> impl Strategy<Value = (u16, u16)> {
    let start = prop_oneof![any::<u16>(), 65500..=u16::MAX];
    (start, 0..32u16).prop_map(|(start, len)| (start, start.saturating_add(len)))
}

/// Asserts that `iter` yields `expected` in order, with an exact size hint before each item,
/// then stays exhausted
pub(crate) fn assert_yields_exactly<I>(mut iter: I, expected: &[I::Item])
where
    I: Iterator,
    I::Item: PartialEq + core::fmt::Debug,
{
    for (left, item) in (1..=expected.len()).rev().zip(expected) {
        assert_eq!(iter.size_hint(), (left, Some(left)));
        assert_eq!(iter.next().as_ref(), Some(item));
    }
    assert_eq!(iter.size_hint(), (0, Some(0)));
    assert_eq!(iter.next(), None);
    assert_eq!(iter.next(), None);
    assert_eq!(iter.size_hint(), (0, Some(0)));
}

/// A control field with these bits
pub(crate) fn control(fir: bool, fin: bool, con: bool, uns: bool, seq: u8) -> ControlField {
    ControlField {
        fir,
        fin,
        con,
        uns,
        seq: Sequence::new(seq),
    }
}

/// The fragment `input` holds, whose header is complete
pub(crate) fn parse(input: &[u8]) -> ParsedFragment<'_> {
    ParsedFragment::parse(ParseOptions::default(), input).unwrap()
}
