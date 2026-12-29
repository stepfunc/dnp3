// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! First-in, first-out queues that share a fixed number of slots
//!
//! Each used slot holds a value and is in one queue, and the free slots are a queue too. Moving
//! values between queues only changes links, so appending a whole queue to another takes the same
//! time for any length.

use alloc::boxed::Box;
use core::num::NonZeroU32;

/// The slots, allocated once, that the queues link together
pub(super) struct Slots<T> {
    slots: Box<[Slot<T>]>,
    free: Queue,
}

struct Slot<T> {
    value: Option<T>,
    /// the slot after this one in its queue
    next: Option<Link>,
}

/// A slot's index plus one, so that an `Option<Link>` takes 4 bytes
#[derive(Copy, Clone)]
struct Link(NonZeroU32);

/// A queue of values in [`Slots`], which every call on it has to be given
///
/// It isn't `Copy` or `Clone`, since a value is in only one queue.
#[derive(Default)]
pub(super) struct Queue {
    ends: Option<Ends>,
    len: usize,
}

#[derive(Copy, Clone)]
struct Ends {
    first: Link,
    last: Link,
}

impl Queue {
    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn is_empty(&self) -> bool {
        self.ends.is_none()
    }

    pub(super) fn first<'a, T>(&self, slots: &'a Slots<T>) -> Option<&'a T> {
        slots.slots.get(self.ends?.first.index())?.value.as_ref()
    }

    pub(super) fn first_mut<'a, T>(&self, slots: &'a mut Slots<T>) -> Option<&'a mut T> {
        let slot = slots.slots.get_mut(self.ends?.first.index())?;
        slot.value.as_mut()
    }

    /// add a value at the end, unless no slot is free
    pub(super) fn push<T>(&mut self, value: T, slots: &mut Slots<T>) {
        let Some(link) = slots.free.unlink_first(&mut slots.slots) else {
            return;
        };
        if let Some(slot) = slots.slots.get_mut(link.index()) {
            slot.value = Some(value);
        }
        self.link_last(Self::of_one(link), &mut slots.slots);
    }

    /// remove the first value
    pub(super) fn pop<T>(&mut self, slots: &mut Slots<T>) -> Option<T> {
        let link = self.unlink_first(&mut slots.slots)?;
        let value = slots.slots.get_mut(link.index())?.value.take();
        slots.free.link_last(Self::of_one(link), &mut slots.slots);
        value
    }

    /// remove every value
    pub(super) fn clear<T>(&mut self, slots: &mut Slots<T>) {
        while self.pop(slots).is_some() {}
    }

    /// move the first value to the end of `other`
    pub(super) fn move_first_to<T>(&mut self, other: &mut Self, slots: &mut Slots<T>) {
        if let Some(link) = self.unlink_first(&mut slots.slots) {
            other.link_last(Self::of_one(link), &mut slots.slots);
        }
    }

    /// move every value of `other`, in order, to the end of this queue
    pub(super) fn append<T>(&mut self, other: &mut Self, slots: &mut Slots<T>) {
        self.link_last(core::mem::take(other), &mut slots.slots);
    }

    /// change each value, in order
    pub(super) fn for_each<T, F: FnMut(&mut T)>(&self, slots: &mut Slots<T>, mut change: F) {
        let mut next = self.ends.map(|ends| ends.first);
        while let Some(slot) = next.and_then(|link| slots.slots.get_mut(link.index())) {
            if let Some(value) = &mut slot.value {
                change(value);
            }
            next = slot.next;
        }
    }

    fn of_one(link: Link) -> Self {
        Self {
            ends: Some(Ends {
                first: link,
                last: link,
            }),
            len: 1,
        }
    }

    fn unlink_first<T>(&mut self, slots: &mut [Slot<T>]) -> Option<Link> {
        let Ends { first, last } = self.ends?;
        let next = slots.get_mut(first.index())?.next.take();
        self.ends = next.map(|first| Ends { first, last });
        self.len = self.len.saturating_sub(1);
        Some(first)
    }

    fn link_last<T>(&mut self, other: Self, slots: &mut [Slot<T>]) {
        let Some(added) = other.ends else {
            return;
        };
        let first = match self.ends {
            Some(ends) => {
                if let Some(slot) = slots.get_mut(ends.last.index()) {
                    slot.next = Some(added.first);
                }
                ends.first
            }
            None => added.first,
        };
        self.ends = Some(Ends {
            first,
            last: added.last,
        });
        self.len = self.len.saturating_add(other.len);
    }
}

impl<T> Slots<T> {
    pub(super) fn new(capacity: usize) -> Self {
        let mut slots: Box<[Slot<T>]> = (0..capacity)
            .map(|_| Slot {
                value: None,
                next: None,
            })
            .collect();
        let mut free = Queue::default();
        for link in (0..capacity).filter_map(Link::new) {
            free.link_last(Queue::of_one(link), &mut slots);
        }
        Self { slots, free }
    }
}

impl Link {
    fn new(index: usize) -> Option<Self> {
        let number = u32::try_from(index).ok()?.checked_add(1)?;
        NonZeroU32::new(number).map(Self)
    }

    fn index(self) -> usize {
        usize::try_from(self.0.get())
            .unwrap_or(usize::MAX)
            .saturating_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    impl Queue {
        /// The index of each slot, following the links, which the ends and the length must match
        fn indices<T>(&self, slots: &Slots<T>) -> Vec<usize> {
            let mut indices = Vec::new();
            let mut next = self.ends.map(|ends| ends.first);
            while let Some(link) = next {
                assert!(indices.len() < self.len, "more slots than the length");
                indices.push(link.index());
                next = slots.slots[link.index()].next;
            }
            assert_eq!(indices.len(), self.len);
            assert_eq!(
                indices.last().copied(),
                self.ends.map(|ends| ends.last.index())
            );
            indices
        }

        /// the values, in order
        pub(in super::super) fn values<'a, T>(&self, slots: &'a Slots<T>) -> Vec<&'a T> {
            let indices = self.indices(slots).into_iter();
            indices
                .map(|index| slots.slots[index].value.as_ref().unwrap())
                .collect()
        }
    }

    impl<T> Slots<T> {
        /// Every slot is in exactly one of `queues`, which are all of them, or free and empty
        pub(in super::super) fn check(&self, queues: &[&Queue], capacity: usize) {
            let free = self.free.indices(self);
            assert!(free.iter().all(|index| self.slots[*index].value.is_none()));
            let mut all: Vec<_> = queues.iter().flat_map(|x| x.indices(self)).collect();
            all.extend(free);
            all.sort_unstable();
            assert_eq!(all, (0..capacity).collect::<Vec<_>>());
            assert_eq!(self.slots.len(), capacity);
        }
    }
}
