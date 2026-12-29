// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Visits events of several groups in the order they were inserted

use super::group::{GROUPS, Group};
use super::queue::{Queue, Slots};
use super::record::Record;

/// Visits one queue of each group, oldest event first
///
/// A queue is already in order, so the oldest event of all is always the first one of some queue.
/// This holds the first event of each queue, sorted.
pub(super) struct OldestFirst<Q> {
    /// the queue of a group to visit, if any
    queue: Q,
    /// the first event of each queue, the oldest one last
    firsts: [First; GROUPS],
    len: usize,
    /// the group visited last, whose queue has a new first event
    visited: Option<usize>,
}

#[derive(Copy, Clone, Default)]
struct First {
    id: u64,
    group: usize,
}

impl<Q> OldestFirst<Q>
where
    Q: Fn(&Group) -> Option<&Queue>,
{
    pub(super) fn new(groups: &[Group], slots: &Slots<Record>, queue: Q) -> Self {
        let mut order = Self {
            queue,
            firsts: [First::default(); GROUPS],
            len: 0,
            visited: None,
        };
        for index in 0..groups.len() {
            order.add_first_of(index, groups, slots);
        }
        order
    }

    /// The group whose queue has the oldest event, which the caller has to take from the queue
    /// before the next call
    pub(super) fn next<'a>(
        &mut self,
        groups: &'a mut [Group],
        slots: &Slots<Record>,
    ) -> Option<&'a mut Group> {
        if let Some(visited) = self.visited {
            self.add_first_of(visited, groups, slots);
        }
        self.len = self.len.checked_sub(1)?;
        let oldest = self.firsts.get(self.len)?.group;
        self.visited = Some(oldest);
        groups.get_mut(oldest)
    }

    fn add_first_of(&mut self, index: usize, groups: &[Group], slots: &Slots<Record>) {
        let queue = groups.get(index).and_then(&self.queue);
        if let Some(record) = queue.and_then(|queue| queue.first(slots)) {
            self.add(First {
                id: record.id,
                group: index,
            });
        }
    }

    fn add(&mut self, mut added: First) {
        // put it in its place, and move each older one along
        for first in self.firsts.iter_mut().take(self.len) {
            if first.id < added.id {
                core::mem::swap(first, &mut added);
            }
        }
        if let Some(end) = self.firsts.get_mut(self.len) {
            *end = added;
            self.len = self.len.saturating_add(1);
        }
    }
}
