// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::vec::Vec;

/// A map from small integer keys to values, in two vectors sorted by key
///
/// # Why this layout
///
/// It holds an outstation's points. They're added when the outstation is set up, mostly in order,
/// and looked up for as long as it runs. Their indices are contiguous, or in segments with gaps
/// between them. It also holds a master's associations, by address: far fewer, but larger.
///
/// - A lookup first tries the position the key has if no key is missing before it, and searches
///   only if that fails. It never compares values, so their size doesn't slow it down.
/// - Nothing that looks up or walks the map can panic, which the no-panic check can't prove of a
///   `BTreeMap`.
/// - Few points take little memory, unlike in a `BTreeMap`, whose nodes have room for 11.
///
/// What it costs: adding or removing a key moves every value after it.
pub(crate) struct VecMap<K, V> {
    /// in increasing order
    keys: Vec<K>,
    /// the value of each key, at the same position
    values: Vec<V>,
}

impl<K, V> Default for VecMap<K, V> {
    fn default() -> Self {
        Self {
            keys: Vec::new(),
            values: Vec::new(),
        }
    }
}

impl<K: Copy + Ord + Into<u16>, V> VecMap<K, V> {
    pub(crate) fn contains(&self, key: K) -> bool {
        self.find(key).is_ok()
    }

    pub(crate) fn get_mut(&mut self, key: K) -> Option<&mut V> {
        let position = self.find(key).ok()?;
        self.values.get_mut(position)
    }

    /// Add what `value` makes at `key` and return it, or `None` if the key exists, which leaves
    /// the map unchanged
    pub(crate) fn insert_with<F: FnOnce() -> V>(&mut self, key: K, value: F) -> Option<&mut V> {
        let position = self.find(key).err()?;
        insert_at(&mut self.keys, position, key);
        insert_at(&mut self.values, position, value());
        self.values.get_mut(position)
    }

    pub(crate) fn remove(&mut self, key: K) -> Option<V> {
        let position = self.find(key).ok()?;
        remove_at(&mut self.keys, position)?;
        remove_at(&mut self.values, position)
    }

    /// The position of `key`, or the position to insert it at
    fn find(&self, key: K) -> Result<usize, usize> {
        match self.guess(key) {
            Some(position) => Ok(position),
            None => self.keys.binary_search(&key),
        }
    }

    /// The position of `key`, if no key between the first one and it is missing
    fn guess(&self, key: K) -> Option<usize> {
        let first = *self.keys.first()?;
        let position = usize::from(key.into().checked_sub(first.into())?);
        (*self.keys.get(position)? == key).then_some(position)
    }
}

/// What only an outstation does with a map, of its points and attributes
#[cfg(feature = "outstation")]
impl<K: Copy + Ord + Into<u16>, V> VecMap<K, V> {
    pub(crate) fn len(&self) -> usize {
        self.keys.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// The first and last keys, or `None` if the map is empty
    pub(crate) fn ends(&self) -> Option<(K, K)> {
        Some((*self.keys.first()?, *self.keys.last()?))
    }

    pub(crate) fn get(&self, key: K) -> Option<&V> {
        self.values.get(self.find(key).ok()?)
    }

    /// Add `value` at `key` and return it, or `None` if the key exists, which leaves the map
    /// unchanged
    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<&mut V> {
        self.insert_with(key, || value)
    }

    /// The entries in order
    pub(crate) fn iter(&self) -> impl Iterator<Item = (K, &V)> {
        self.keys.iter().copied().zip(&self.values)
    }

    /// The entries from `first` through `last` in order, or none if `first` is past `last`
    pub(crate) fn range(&self, first: K, last: K) -> impl Iterator<Item = (K, &V)> {
        let (start, end) = self.span(first, last);
        let keys = self.keys.get(start..end).unwrap_or_default();
        let values = self.values.get(start..end).unwrap_or_default();
        keys.iter().copied().zip(values)
    }

    /// The entries from `first` through `last` in order, with their values mutable, or none if
    /// `first` is past `last`
    pub(crate) fn range_mut(&mut self, first: K, last: K) -> impl Iterator<Item = (K, &mut V)> {
        let (start, end) = self.span(first, last);
        let keys = self.keys.get(start..end).unwrap_or_default();
        let values = self.values.get_mut(start..end).unwrap_or_default();
        keys.iter().copied().zip(values)
    }

    /// The position of `first`, or of the key after it, and the position after `last`
    fn span(&self, first: K, last: K) -> (usize, usize) {
        (
            self.keys.partition_point(|key| *key < first),
            self.keys.partition_point(|key| *key <= last),
        )
    }
}

/// What only a master does with a map, of its associations
#[cfg(feature = "master")]
impl<K, V> VecMap<K, V> {
    /// The values, in the order of their keys
    pub(crate) fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.values.iter_mut()
    }
}

/// Insert `item` at `position`, moving the items after it, or do nothing if it's past the end
///
/// This is `Vec::insert` without its panic.
fn insert_at<T>(items: &mut Vec<T>, position: usize, mut item: T) {
    // an eighth, rather than the double that `push` makes room for, leaves little unused
    if items.len() == items.capacity() {
        items.reserve_exact((items.len() / 8).saturating_add(1));
    }
    let Some(after) = items.get_mut(position..) else {
        return;
    };
    for next in after {
        core::mem::swap(next, &mut item);
    }
    items.push(item);
}

/// Remove and return the item at `position`, moving back the items after it
///
/// This is `Vec::remove` without its panic.
fn remove_at<T>(items: &mut Vec<T>, position: usize) -> Option<T> {
    items.get(position)?;
    let mut item = items.pop()?;
    for previous in items.get_mut(position..)?.iter_mut().rev() {
        core::mem::swap(previous, &mut item);
    }
    Some(item)
}

#[cfg(test)]
#[expect(
    clippy::arithmetic_side_effects,
    reason = "the tests lay out keys within the key space"
)]
mod tests {
    use super::*;

    /// The databases the map is built for, and the ends of the key space
    fn layouts() -> Vec<Vec<u16>> {
        vec![
            vec![],
            vec![0],
            vec![u16::MAX],
            vec![0, u16::MAX],
            // contiguous from the first index, from a later one, to the last one, and all of them
            (0..100).collect(),
            (1000..1100).collect(),
            (65_436..=u16::MAX).collect(),
            (0..=u16::MAX).collect(),
            // contiguous but for one key far away
            (0..100).chain([60_000]).collect(),
            // segments with uneven lengths and gaps
            (5..6)
                .chain(8..70)
                .chain(71..75)
                .chain(1000..1200)
                .collect(),
            // every key alone
            (0..9000).map(|x| x * 7).collect(),
        ]
    }

    /// Catches a guess that's taken without checking its key, and a miss that reports the wrong
    /// place to insert
    #[test]
    fn finds_every_key_and_the_place_of_every_missing_one() {
        for keys in layouts() {
            let mut map = VecMap::default();
            for key in &keys {
                assert!(map.insert(*key, *key).is_some());
            }
            for key in 0..=u16::MAX {
                assert_eq!(map.find(key), keys.binary_search(&key));
            }
        }
    }

    /// Catches a guess that's off by one or never right, which only makes a lookup slower
    #[test]
    fn guesses_every_key_with_none_missing_before_it() {
        let mut map = VecMap::default();
        // the last key follows a gap
        for key in (1000u16..1100).chain([1101]) {
            assert!(map.insert(key, ()).is_some());
        }
        for position in 0..100 {
            let key = map.keys[position];
            assert_eq!(map.guess(key), Some(position));
        }
        assert_eq!(map.guess(1101), None);
    }

    /// Catches growth by doubling, which would leave up to half of the memory of the points unused
    #[test]
    fn growing_leaves_at_most_an_eighth_unused() {
        let mut map = VecMap::default();
        for key in 0u16..1000 {
            assert!(map.insert(key, key).is_some());
            let most = map.len() + map.len() / 8 + 1;
            assert!(map.keys.capacity() <= most);
            assert!(map.values.capacity() <= most);
        }
    }

    /// `VecMap` against a `BTreeMap`
    ///
    /// After every operation the map must have returned what the `BTreeMap` did, and hold the same
    /// entries in the same order, as many keys as values, and the same first and last key.
    ///
    /// A case starts with up to 5 segments of up to 12 keys, with gaps of 1 to 20 keys between
    /// them, at the start or the end of the key space or anywhere in it. Then come up to 60
    /// operations. Most of their keys are in the segments or next to them, so they find keys, miss
    /// them in a gap, fill gaps and split segments; the rest are any key or either end of the key
    /// space. A range's ends are drawn apart, so some ranges are reversed.
    mod model {
        use alloc::collections::BTreeMap;

        use proptest::prelude::*;

        use super::*;
        use crate::util::test_support::proptest_config;

        #[derive(Clone, Debug)]
        enum Op {
            Insert(u16, u8),
            Remove(u16),
            Set(u16, u8),
            /// add the value to every entry in the range
            AddToRange(u16, u16, u8),
        }

        /// The keys a case starts with, in order
        fn segments() -> impl Strategy<Value = Vec<u16>> {
            let segments = proptest::collection::vec((1u16..=20, 1u16..=12), 0..=5);
            let place = prop_oneof![Just(0), Just(u16::MAX), any::<u16>()];
            (segments, place).prop_map(|(segments, place)| {
                let mut next = 0u16;
                let mut keys = Vec::new();
                for (gap, length) in segments {
                    next += gap;
                    keys.extend(next..next + length);
                    next += length;
                }
                // the segments start at the place, or end at the last key if they don't fit
                let first = keys.first().copied().unwrap_or(0);
                let last = keys.last().copied().unwrap_or(0);
                let start = place.min(u16::MAX - (last - first));
                keys.iter().map(|key| key - first + start).collect()
            })
        }

        /// A key of a map that starts with `keys`
        fn key(keys: &[u16]) -> BoxedStrategy<u16> {
            let anywhere = prop_oneof![Just(0), Just(u16::MAX), any::<u16>()];
            let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
                return prop_oneof![0u16..10, anywhere].boxed();
            };
            let near = first.saturating_sub(2)..=last.saturating_add(2);
            prop_oneof![9 => near, 1 => anywhere].boxed()
        }

        fn op(keys: &[u16]) -> impl Strategy<Value = Op> + use<> {
            let key = || key(keys);
            prop_oneof![
                3 => (key(), any::<u8>()).prop_map(|(key, value)| Op::Insert(key, value)),
                3 => key().prop_map(Op::Remove),
                1 => (key(), any::<u8>()).prop_map(|(key, value)| Op::Set(key, value)),
                2 => (key(), key(), any::<u8>()).prop_map(|(a, b, x)| Op::AddToRange(a, b, x)),
            ]
        }

        fn case() -> impl Strategy<Value = (Vec<u16>, Vec<Op>)> {
            segments().prop_flat_map(|keys| {
                let ops = proptest::collection::vec(op(&keys), 0..=60);
                (Just(keys), ops)
            })
        }

        /// The entries of the model from `first` through `last`, whose `range` panics if they're
        /// reversed
        fn range(model: &BTreeMap<u16, u8>, first: u16, last: u16) -> Vec<(u16, u8)> {
            let entries = model.iter().map(|(key, value)| (*key, *value));
            entries
                .filter(|(key, _)| (first..=last).contains(key))
                .collect()
        }

        fn check(map: &VecMap<u16, u8>, model: &BTreeMap<u16, u8>) -> Result<(), TestCaseError> {
            let entries: Vec<_> = map.iter().map(|(key, value)| (key, *value)).collect();
            prop_assert_eq!(entries, range(model, 0, u16::MAX));
            prop_assert_eq!(map.keys.len(), map.values.len());
            prop_assert_eq!(map.len(), model.len());
            prop_assert_eq!(map.is_empty(), model.is_empty());
            let ends = model.first_key_value().zip(model.last_key_value());
            prop_assert_eq!(map.ends(), ends.map(|(first, last)| (*first.0, *last.0)));
            Ok(())
        }

        proptest! {
            #![proptest_config(proptest_config(512))]

            #[test]
            fn behaves_like_a_btree_map((keys, ops) in case()) {
                let mut map = VecMap::default();
                let mut model = BTreeMap::new();
                for key in keys {
                    prop_assert!(map.insert(key, 0).is_some());
                    model.insert(key, 0);
                }
                check(&map, &model)?;
                for op in ops {
                    match op {
                        Op::Insert(key, value) => {
                            let is_new = !model.contains_key(&key);
                            model.entry(key).or_insert(value);
                            prop_assert_eq!(map.insert(key, value).copied(), is_new.then_some(value));
                        }
                        Op::Remove(key) => {
                            prop_assert_eq!(map.contains(key), model.contains_key(&key));
                            prop_assert_eq!(map.remove(key), model.remove(&key));
                        }
                        Op::Set(key, value) => {
                            prop_assert_eq!(map.get(key), model.get(&key));
                            let old = map.get_mut(key).map(|x| core::mem::replace(x, value));
                            let expected = model.get_mut(&key);
                            prop_assert_eq!(old, expected.map(|x| core::mem::replace(x, value)));
                        }
                        Op::AddToRange(first, last, more) => {
                            let expected = range(&model, first, last);
                            let entries = map.range(first, last).map(|(key, x)| (key, *x));
                            prop_assert_eq!(entries.collect::<Vec<_>>(), &*expected);
                            let mut changed = Vec::new();
                            for (key, value) in map.range_mut(first, last) {
                                changed.push((key, *value));
                                *value = value.wrapping_add(more);
                            }
                            prop_assert_eq!(changed, &*expected);
                            for (key, value) in expected {
                                model.insert(key, value.wrapping_add(more));
                            }
                        }
                    }
                    check(&map, &model)?;
                }
            }
        }
    }
}
