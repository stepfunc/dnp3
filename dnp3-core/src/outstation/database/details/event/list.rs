// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::boxed::Box;

#[derive(Copy, Clone)]
struct MetaData {
    prev: Option<usize>,
    next: Option<usize>,
}

struct Entry<T> {
    data: T,
    metadata: MetaData,
}

impl<T> Entry<T> {
    /// an entry at the end of the list, after `prev`
    fn last(data: T, prev: Option<usize>) -> Self {
        Self {
            data,
            metadata: MetaData { prev, next: None },
        }
    }
}

/// A slot of the list: an entry, or a link in the chain of free slots
enum Slot<T> {
    Free { next: Option<usize> },
    Used(Entry<T>),
}

#[derive(Copy, Clone)]
struct State {
    head: usize,
    tail: usize,
    size: usize,
}

impl State {
    fn new(head: usize, tail: usize, size: usize) -> State {
        State { head, tail, size }
    }

    fn append(&self, new_tail: usize) -> Option<State> {
        Some(Self {
            head: self.head,
            tail: new_tail,
            size: self.size.checked_add(1)?,
        })
    }

    fn single(index: usize) -> State {
        State::new(index, index, 1)
    }
}

/// What [`VecList::visit_mut`] does after visiting an entry
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum Visit {
    /// keep the entry and visit the next one
    Keep,
    /// remove the entry and visit the next one
    Remove,
    /// keep the entry and stop
    Stop,
}

/// A doubly linked list in a fixed number of slots, allocated when it's created
pub(crate) struct VecList<T> {
    slots: Box<[Slot<T>]>,
    // the first free slot, from which the others are chained
    free: Option<usize>,
    state: Option<State>,
}

impl<T> VecList<T> {
    pub(crate) fn new(capacity: usize) -> Self {
        let slots = (0..capacity)
            .map(|idx| Slot::Free {
                next: idx.checked_add(1).filter(|next| *next < capacity),
            })
            .collect();
        Self {
            slots,
            free: (capacity > 0).then_some(0),
            state: None,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.state.map_or(0, |x| x.size)
    }

    pub(crate) fn is_full(&self) -> bool {
        self.len() == self.slots.len()
    }

    /// append an entry, returning false if the list is full
    #[must_use]
    pub(crate) fn add(&mut self, item: T) -> bool {
        if self.is_full() {
            return false;
        }
        let Some(idx) = self.free else {
            return false;
        };
        let state = match self.state {
            Some(current) => current.append(idx),
            None => Some(State::single(idx)),
        };
        let Some(state) = state else {
            return false;
        };
        let prev = self.state.map(|x| x.tail);

        // take the first free slot
        let Some(slot) = self.slots.get_mut(idx) else {
            return false;
        };
        let Slot::Free { next } = *slot else {
            return false;
        };
        self.free = next;
        *slot = Slot::Used(Entry::last(item, prev));

        // link the previous tail to the new one
        if let Some(tail) = prev.and_then(|i| self.entry_mut(i)) {
            tail.metadata.next = Some(idx);
        }
        self.state = Some(state);
        true
    }

    /// remove the first entry matching the predicate, returning its data
    pub(crate) fn remove_first<F>(&mut self, predicate: F) -> Option<T>
    where
        F: Fn(&T) -> bool,
    {
        let mut current = self.state.map(|x| x.head);
        while let Some(idx) = current {
            let entry = self.entry(idx)?;
            if predicate(&entry.data) {
                return self.unlink(idx);
            }
            current = entry.metadata.next;
        }
        None
    }

    /// remove every entry matching the predicate, passing each one to `removed` once it's removed
    pub(crate) fn remove_all<F, R>(&mut self, mut predicate: F, mut removed: R)
    where
        F: FnMut(&T) -> bool,
        R: FnMut(&T),
    {
        let mut current = self.state.map(|x| x.head);
        while let Some(idx) = current {
            let Some(entry) = self.entry(idx) else {
                return;
            };
            current = entry.metadata.next;

            if !predicate(&entry.data) {
                continue;
            }
            let Some(data) = self.unlink(idx) else {
                return;
            };
            removed(&data);
        }
    }

    /// visit the entries in order, mutably, removing each one the visitor asks to, until it stops
    pub(crate) fn visit_mut<F>(&mut self, mut visit: F)
    where
        F: FnMut(&mut T) -> Visit,
    {
        let mut current = self.state.map(|x| x.head);
        while let Some(idx) = current {
            current = self.visit_one(idx, &mut visit);
        }
    }

    /// visit the entry at `idx`, returning the next one to visit, if any
    fn visit_one<F>(&mut self, idx: usize, visit: &mut F) -> Option<usize>
    where
        F: FnMut(&mut T) -> Visit,
    {
        let entry = self.entry_mut(idx)?;
        // before the entry is unlinked
        let next = entry.metadata.next;
        match visit(&mut entry.data) {
            Visit::Keep => next,
            Visit::Remove => self.unlink(idx).and(next),
            Visit::Stop => None,
        }
    }

    fn entry(&self, idx: usize) -> Option<&Entry<T>> {
        match self.slots.get(idx)? {
            Slot::Used(entry) => Some(entry),
            Slot::Free { .. } => None,
        }
    }

    fn entry_mut(&mut self, idx: usize) -> Option<&mut Entry<T>> {
        match self.slots.get_mut(idx)? {
            Slot::Used(entry) => Some(entry),
            Slot::Free { .. } => None,
        }
    }

    /// unlink the entry at `idx` and free its slot, returning its data
    fn unlink(&mut self, idx: usize) -> Option<T> {
        let current = self.state?;
        let size = current.size.checked_sub(1)?;

        // free the slot, at the front of the free chain
        let slot = self.slots.get_mut(idx)?;
        let entry = match core::mem::replace(slot, Slot::Free { next: self.free }) {
            Slot::Used(entry) => entry,
            free @ Slot::Free { .. } => {
                *slot = free;
                return None;
            }
        };
        self.free = Some(idx);

        // the removed entry's neighbors determine the new ends
        let metadata = entry.metadata;
        let state = match (metadata.prev, metadata.next) {
            // it was the only entry
            (None, None) => None,
            // it was the tail
            (Some(prev), None) => Some(State::new(current.head, prev, size)),
            // it was the head
            (None, Some(next)) => Some(State::new(next, current.tail, size)),
            // it was in the middle
            (Some(_), Some(_)) => Some(State::new(current.head, current.tail, size)),
        };

        if let Some(prev) = metadata.prev.and_then(|i| self.entry_mut(i)) {
            prev.metadata.next = metadata.next;
        }

        if let Some(next) = metadata.next.and_then(|i| self.entry_mut(i)) {
            next.metadata.prev = metadata.prev;
        }

        self.state = state;
        Some(entry.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ListIterator<'a, T> {
        list: &'a VecList<T>,
        current: Option<usize>,
    }

    impl<'a, T> Iterator for ListIterator<'a, T> {
        // the slot of each entry and its data
        type Item = (usize, &'a T);

        fn next(&mut self) -> Option<Self::Item> {
            let idx = self.current?;
            let entry = self.list.entry(idx)?;
            self.current = entry.metadata.next;
            Some((idx, &entry.data))
        }
    }

    impl<T> VecList<T> {
        fn iter(&self) -> ListIterator<'_, T> {
            ListIterator {
                list: self,
                current: self.state.map(|x| x.head),
            }
        }
    }

    /// `VecList` against a queue model
    ///
    /// After every generated op (add, remove_first, remove_all by value or by position, and
    /// visit_mut removing and changing entries by position until it stops at one), the list must
    /// hold the model's items in insertion order, forward and backward through the same slots,
    /// with the model's ends, size and fullness. `remove_all` must call its closures in walk
    /// order, and `visit_mut` must visit the entries in order up to the one it stops at.
    ///
    /// The model is independent of the list. It looks inside only to check that the list has the
    /// capacity it was created with, and that each slot is either live, on the links, or free, on
    /// the chain of free slots, exactly once; which free slot is reused first is the list's choice.
    ///
    /// The generator uses capacities 0..8, up to 64 ops, values from a small range so that
    /// predicates match several entries, and position masks for remove_all. It is built to reach
    /// a full list (and capacity 0), slot reuse, remove_first at the head and further in or with
    /// no match, and remove_all and visit_mut of none, all, adjacent, interior and both-end
    /// entries, with visit_mut stopping at the head, further in or not at all.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "the model picks entries and counts them"
    )]
    mod model {
        use super::*;

        use alloc::collections::VecDeque;
        use core::cell::Cell;

        use proptest::prelude::*;

        // every entry is distinct, with a value from a small range for predicates to match
        #[derive(Copy, Clone, Debug, PartialEq)]
        struct Item {
            id: u32,
            value: u8,
        }

        // a call from remove_all into one of its closures
        #[derive(Copy, Clone, Debug, PartialEq)]
        enum Call {
            Predicate(u32),
            Removed(u32),
        }

        #[derive(Debug, Clone)]
        enum Op {
            Add(u8),
            RemoveFirst(u8),
            RemoveAll(u8),
            // remove_all of the live entries at the positions whose bits are set
            RemovePositions(u8),
            // visit_mut, removing the entries at the positions whose bits are set and changing the
            // value of the others, until it stops at the position, if any
            Visit(u8, Option<usize>),
        }

        // a small range of values, so that predicates match more than one entry
        fn value() -> impl Strategy<Value = u8> {
            0u8..4
        }

        fn op() -> impl Strategy<Value = Op> {
            prop_oneof![
                3 => value().prop_map(Op::Add),
                2 => value().prop_map(Op::RemoveFirst),
                1 => value().prop_map(Op::RemoveAll),
                2 => any::<u8>().prop_map(Op::RemovePositions),
                2 => (any::<u8>(), prop::option::of(0usize..8)).prop_map(|(m, s)| Op::Visit(m, s)),
            ]
        }

        fn at_positions(mask: u8) -> impl Fn(usize, &Item) -> bool {
            move |position, _| position < 8 && mask & (1 << position) != 0
        }

        // the list must behave like a bounded queue of items in insertion order
        struct Model {
            capacity: usize,
            next_id: u32,
            live: VecDeque<Item>,
        }

        impl Model {
            fn new(capacity: usize) -> Self {
                Self {
                    capacity,
                    next_id: 0,
                    live: VecDeque::new(),
                }
            }

            fn apply(&mut self, list: &mut VecList<Item>, op: Op) {
                match op {
                    Op::Add(value) => {
                        let item = Item {
                            id: self.next_id,
                            value,
                        };
                        self.next_id += 1;
                        let added = list.add(item);
                        let has_room = self.live.len() < self.capacity;
                        assert_eq!(added, has_room);
                        if has_room {
                            self.live.push_back(item);
                        }
                    }
                    Op::RemoveFirst(value) => {
                        let result = list.remove_first(|x| x.value == value);
                        match self.live.iter().position(|x| x.value == value) {
                            Some(position) => assert_eq!(result, self.live.remove(position)),
                            None => assert_eq!(result, None),
                        }
                    }
                    Op::RemoveAll(value) => {
                        self.remove_all(list, |_, item| item.value == value);
                    }
                    Op::RemovePositions(mask) => {
                        self.remove_all(list, at_positions(mask));
                    }
                    Op::Visit(mask, stop) => self.visit(list, mask, stop),
                }
            }

            fn visit(&mut self, list: &mut VecList<Item>, mask: u8, stop: Option<usize>) {
                let remove = at_positions(mask);
                let action = |position: usize, item: &Item| {
                    if stop == Some(position) {
                        Visit::Stop
                    } else if remove(position, item) {
                        Visit::Remove
                    } else {
                        Visit::Keep
                    }
                };
                let next_value = |value: u8| (value + 1) % 4;

                let mut visited = Vec::new();
                list.visit_mut(|item| {
                    let action = action(visited.len(), item);
                    visited.push(item.id);
                    if action == Visit::Keep {
                        item.value = next_value(item.value);
                    }
                    action
                });

                let mut expected = Vec::new();
                let mut live = VecDeque::new();
                let mut stopped = false;
                for (position, item) in self.live.iter().enumerate() {
                    if stopped {
                        live.push_back(*item);
                        continue;
                    }
                    expected.push(item.id);
                    match action(position, item) {
                        Visit::Keep => live.push_back(Item {
                            value: next_value(item.value),
                            ..*item
                        }),
                        Visit::Remove => {}
                        Visit::Stop => {
                            live.push_back(*item);
                            stopped = true;
                        }
                    }
                }
                assert_eq!(visited, expected);
                self.live = live;
            }

            // remove_all of the live entries `select` picks by position
            fn remove_all<S>(&mut self, list: &mut VecList<Item>, select: S)
            where
                S: Fn(usize, &Item) -> bool,
            {
                let selected: Vec<u32> = self
                    .live
                    .iter()
                    .enumerate()
                    .filter(|(position, item)| select(*position, item))
                    .map(|(_, item)| item.id)
                    .collect();

                // the calls expected in walk order, and the entries removed
                let mut expected = Vec::new();
                let mut removed = Vec::new();
                for item in self.live.iter() {
                    expected.push(Call::Predicate(item.id));
                    if selected.contains(&item.id) {
                        removed.push(item.id);
                        expected.push(Call::Removed(item.id));
                    }
                }

                let calls = Cell::new(Vec::new());
                let record = |call| {
                    let mut log = calls.take();
                    log.push(call);
                    calls.set(log);
                };
                list.remove_all(
                    |x| {
                        record(Call::Predicate(x.id));
                        selected.contains(&x.id)
                    },
                    |x| record(Call::Removed(x.id)),
                );

                assert_eq!(calls.into_inner(), expected);

                self.live.retain(|item| !removed.contains(&item.id));
            }

            fn check(&self, list: &VecList<Item>) {
                assert_eq!(list.len(), self.live.len());
                assert_eq!(list.is_full(), self.live.len() == self.capacity);

                // forward, bounded, so that a cycle in the links fails here instead of hanging
                let forward: Vec<(usize, Item)> = list
                    .iter()
                    .take(self.live.len() + 1)
                    .map(|(slot, x)| (slot, *x))
                    .collect();
                assert_eq!(
                    forward.iter().map(|(_, x)| *x).collect::<Vec<_>>(),
                    self.live.iter().copied().collect::<Vec<_>>()
                );

                // backward from the tail, through the same slots
                let mut backward = Vec::new();
                let mut current = list.state.map(|s| s.tail);
                while let Some(idx) = current {
                    if backward.len() > self.live.len() {
                        break;
                    }
                    let entry = list.entry(idx).unwrap();
                    backward.push((idx, entry.data));
                    current = entry.metadata.prev;
                }
                backward.reverse();
                assert_eq!(backward, forward);

                // the stored ends and size
                let expected = match (forward.first(), forward.last()) {
                    (Some((head, _)), Some((tail, _))) => Some((*head, *tail, forward.len())),
                    _ => None,
                };
                assert_eq!(list.state.map(|s| (s.head, s.tail, s.size)), expected);

                // the list has the capacity it was created with, and every slot is either live or
                // free, never both: the chain of free slots, bounded so that a cycle fails here
                // instead of hanging, holds only free slots, and with the live ones covers each
                // slot once
                assert_eq!(list.slots.len(), self.capacity);
                let mut free = Vec::new();
                let mut current = list.free;
                while let Some(idx) = current {
                    assert!(free.len() < self.capacity, "the free chain has a cycle");
                    match list.slots.get(idx) {
                        Some(Slot::Free { next }) => {
                            free.push(idx);
                            current = *next;
                        }
                        _ => panic!("the free chain reaches slot {idx}, which isn't free"),
                    }
                }
                let mut slots: Vec<usize> =
                    forward.iter().map(|(slot, _)| *slot).chain(free).collect();
                slots.sort_unstable();
                assert_eq!(slots, (0..self.capacity).collect::<Vec<_>>());
            }
        }

        proptest! {
            #![proptest_config(crate::util::test_support::proptest_config(256))]

            #[test]
            fn behaves_like_a_bounded_queue(
                capacity in 0usize..8,
                ops in prop::collection::vec(op(), 0..64),
            ) {
                let mut list = VecList::new(capacity);
                let mut model = Model::new(capacity);
                model.check(&list);
                for op in ops {
                    model.apply(&mut list, op);
                    model.check(&list);
                }
            }
        }
    }
}
