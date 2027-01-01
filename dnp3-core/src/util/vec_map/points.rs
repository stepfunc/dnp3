// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What an outstation does with a map of points besides looking them up

use crate::util::vec_map::VecMap;

impl<K, V> VecMap<K, V> {
    pub(crate) fn len(&self) -> usize {
        self.keys.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

impl<K: Copy + Ord + Into<u16>, V> VecMap<K, V> {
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
