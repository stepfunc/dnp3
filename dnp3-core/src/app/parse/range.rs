// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::count::{CountIterator, CountSequence};
use crate::app::parse::traits::FixedSize;

use scursor::{ReadCursor, ReadError};

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct InvalidRange {
    pub(crate) start: u16,
    pub(crate) stop: u16,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Range {
    start: u16,
    stop: u16,
    count: usize,
}

impl Range {
    /// construct a range in a way that ensures only a valid range can be obtained
    pub(crate) fn from(start: u16, stop: u16) -> Result<Self, InvalidRange> {
        let count = usize::from(stop)
            .checked_sub(start.into())
            .and_then(|n| n.checked_add(1))
            .ok_or(InvalidRange { start, stop })?;

        Ok(Self { start, stop, count })
    }

    pub(crate) fn get_start(&self) -> u16 {
        self.start
    }

    /// the last index of a range from [`Range::from`]
    pub(crate) fn get_stop(&self) -> u16 {
        self.stop
    }

    pub(crate) fn get_count(&self) -> usize {
        self.count
    }
}

#[derive(Debug, PartialEq)]
pub(crate) struct RangedSequence<'a, T>
where
    T: FixedSize,
{
    start: u16,
    values: CountSequence<'a, T>,
}

impl<'a, T> RangedSequence<'a, T>
where
    T: FixedSize,
{
    pub(crate) fn parse(
        range: Range,
        cursor: &mut ReadCursor<'a>,
    ) -> Result<RangedSequence<'a, T>, ReadError> {
        Ok(Self {
            start: range.start,
            values: CountSequence::parse_many(range.count, cursor)?,
        })
    }

    pub(crate) fn iter(&self) -> RangeIterator<'a, T> {
        RangeIterator {
            index: self.start,
            values: self.values.iter(),
        }
    }
}

/// The values of a range, each with its index
pub(crate) struct RangeIterator<'a, T> {
    index: u16,
    values: CountIterator<'a, T>,
}

impl<T> Iterator for RangeIterator<'_, T>
where
    T: FixedSize,
{
    type Item = (T, u16);

    #[cfg_attr(all(test, dnp3_no_panic), no_panic::no_panic)]
    fn next(&mut self) -> Option<Self::Item> {
        let value = self.values.next()?;
        let index = self.index;
        // the range's count ends the values at its last index, so this saturates only after it
        self.index = index.saturating_add(1);
        Some((value, index))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.values.size_hint()
    }
}

/// a start and stop up to 32 indices apart, with the top of the index space more likely
#[cfg(test)]
pub(crate) fn start_stop() -> impl proptest::strategy::Strategy<Value = (u16, u16)> {
    use proptest::prelude::*;

    let start = prop_oneof![any::<u16>(), 65500..=u16::MAX];
    (start, 0..32u16).prop_map(|(start, len)| (start, start.saturating_add(len)))
}

/// Asserts that `iter` yields `expected` in order, with an exact size hint before each item,
/// then stays exhausted
#[cfg(test)]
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

#[cfg(test)]
mod tests {
    //! Property: a ranged sequence of u16 values over 1 to 32 indices (half of them near the top of
    //! the index space), followed by 0 to 3 trailing bytes, reads exactly its objects, yields each
    //! value with its index and an exact size hint, stays exhausted, and fails one byte short. The
    //! test encodes the values and their indices itself, independently of the parser. Ranges
    //! with the start after the stop aren't generated; `header_identity_tests` rejects them for
    //! every variation. The examples fix a start of 0, which the generator rarely draws, the last
    //! index, trailing bytes, and a range of all 65,536 indices.

    use super::*;

    use proptest::prelude::*;

    /// The ranged sequence of `values` from `start` to `stop`, followed by `trailing`, reads
    /// exactly its objects and yields each with its index, then stays exhausted; one byte less is
    /// an error
    fn check((start, stop): (u16, u16), values: &[u16], trailing: &[u8]) {
        let expected: Vec<(u16, u16)> = values.iter().copied().zip(start..=stop).collect();
        let objects: Vec<u8> = expected.iter().flat_map(|(x, _)| x.to_le_bytes()).collect();
        let bytes = [objects.as_slice(), trailing].concat();
        let range = Range::from(start, stop).unwrap();

        let mut cursor = ReadCursor::new(&bytes);
        let seq = RangedSequence::<u16>::parse(range, &mut cursor).unwrap();
        assert_eq!(cursor.remaining(), trailing.len());
        assert_yields_exactly(seq.iter(), &expected);

        let short = &objects[..objects.len().saturating_sub(1)];
        RangedSequence::<u16>::parse(range, &mut ReadCursor::new(short)).unwrap_err();
    }

    #[test]
    fn ranged_sequence_examples() {
        // a trailing byte the sequence leaves unread
        check((10, 12), &[1, 2, 3], &[0xFF]);
        // ends at the last index without wrapping
        check((65534, 65535), &[1, 2], &[]);
        // two objects from index 0, with the size hint counting down, rejected one byte short
        check((0, 1), &[1, 2], &[]);
    }

    #[test]
    fn ranged_sequence_reads_every_index() {
        // 65,536 objects, one more than a u16 count holds
        let values: Vec<u16> = (0..=u16::MAX).collect();
        check((0, u16::MAX), &values, &[]);
    }

    proptest! {
        #![proptest_config(crate::util::test_support::proptest_config(256))]

        /// A ranged sequence reads exactly its objects and yields each with its index, then
        /// stays exhausted; one byte less is an error
        #[test]
        fn ranged_sequence_yields_each_index_once(
            range in start_stop(),
            values in prop::collection::vec(any::<u16>(), 32),
            trailing in prop::collection::vec(any::<u8>(), 0..4),
        ) {
            check(range, &values, &trailing);
        }
    }
}
