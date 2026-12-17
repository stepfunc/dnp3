// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::AttrSet;
use crate::app::Iin2;
use crate::outstation::database::details::attrs::map::SetMap;
use crate::outstation::database::details::WriteProgress;
use crate::outstation::database::read::{AttrHeader, InEverySet};
use crate::outstation::read_log::ReadLog;
use crate::util::bounded::{BoundedQueue, Full};
use scursor::WriteCursor;

use super::{write_attr_list, write_attribute};

/// A single selection
#[derive(Debug)]
struct Selected {
    set: AttrSet,
    current: u8,
    end: u8,
}

impl Selected {
    fn all(set: AttrSet) -> Self {
        Self {
            set,
            current: 0,
            end: 253,
        }
    }

    fn single(set: AttrSet, var: u8) -> Self {
        Self {
            set,
            current: var,
            end: var,
        }
    }

    fn current(&self) -> (AttrSet, u8) {
        (self.set, self.current)
    }

    /// return true if completed
    fn advance(&mut self) -> bool {
        if self.current == self.end {
            true
        } else {
            match self.current.checked_add(1) {
                Some(x) => {
                    self.current = x;
                    false
                }
                None => true,
            }
        }
    }
}

struct Selection {
    selected: BoundedQueue<Selected>,
    /// the selections refused since the last clear, because the queue was full
    refused: usize,
}

impl Selection {
    fn push(&mut self, s: Selected) -> Iin2 {
        match self.selected.try_push(s) {
            Ok(()) => Iin2::default(),
            Err(Full(_)) => {
                self.refused = self.refused.saturating_add(1);
                Iin2::PARAMETER_ERROR
            }
        }
    }

    fn write_all<L: ReadLog>(&mut self, cursor: &mut WriteCursor, map: &SetMap) -> WriteProgress {
        while let Some(item) = self.selected.front_mut() {
            let (set, var) = item.current();
            if Self::write_one::<L>(set, var, cursor, map) == WriteProgress::Partial {
                return WriteProgress::Partial;
            }
            if item.advance() {
                self.selected.pop_front();
            }
        }
        WriteProgress::Complete
    }

    fn write_one<L: ReadLog>(
        set: AttrSet,
        var: u8,
        cursor: &mut WriteCursor,
        map: &SetMap,
    ) -> WriteProgress {
        if var == crate::app::attr::var::LIST_OF_ATTRIBUTE_VARIATIONS {
            let Some(vars) = map.variations(set) else {
                return WriteProgress::Complete;
            };
            return write_attr_list(set, cursor, vars);
        }

        let Ok(attr) = map.get(set, var) else {
            return WriteProgress::Complete;
        };
        write_attribute::<L>(cursor, attr)
    }

    fn clear(&mut self) {
        self.selected.clear();
        self.refused = 0;
    }
}

pub(crate) struct AttrHandler {
    map: SetMap,
    selection: Selection,
}

impl AttrHandler {
    /// Attribute selections per READ, which `max_read_request_headers` doesn't change
    pub(crate) const MAX_SELECTED: usize = 32;

    pub(crate) fn new(max_selected: usize) -> Self {
        Self {
            map: SetMap::default(),
            selection: Selection {
                selected: BoundedQueue::new(max_selected),
                refused: 0,
            },
        }
    }

    pub(crate) fn get_attr_map(&mut self) -> &mut SetMap {
        &mut self.map
    }

    pub(crate) fn write<L: ReadLog>(&mut self, cursor: &mut WriteCursor) -> WriteProgress {
        self.selection.write_all::<L>(cursor, &self.map)
    }

    pub(crate) fn reset(&mut self) {
        self.selection.clear();
    }

    /// the number of attribute sets defined
    pub(crate) fn set_count(&self) -> usize {
        self.map.set_count()
    }

    /// The attribute sets a header names, which admission counts: every set, or each set of its
    /// range, defined or not, since each costs a lookup
    pub(crate) fn sets_named(&self, header: AttrHeader) -> usize {
        match header {
            AttrHeader::All(_) => self.set_count(),
            AttrHeader::Range { start, stop, .. } => (start..=stop).len(),
        }
    }

    /// Select the attributes a header asks for
    pub(crate) fn select(&mut self, header: AttrHeader) -> Iin2 {
        match header {
            AttrHeader::All(in_every_set) => {
                let selected: fn(AttrSet) -> Selected = match in_every_set {
                    InEverySet::AllAttributes => Selected::all,
                    InEverySet::VariationList => |set| Selected::single(set, 255),
                };
                let mut iin2 = Iin2::default();
                for set in self.map.sets() {
                    iin2 |= self.selection.push(selected(set));
                }
                iin2
            }
            AttrHeader::Range { var, start, stop } => {
                let mut iin2 = Iin2::default();
                for set in (start..=stop).map(AttrSet::new) {
                    iin2 |= self.select_in_set(var, set);
                }
                iin2
            }
        }
    }

    /// Select a variation in one set of a range: a set that isn't defined is skipped with a
    /// parameter error, as static points past those installed are. `SetMap::get` tells a missing
    /// set from a missing attribute for one attribute; 254 and 255 check the set here
    fn select_in_set(&mut self, var: u8, set: AttrSet) -> Iin2 {
        match var {
            254 | 255 if !self.map.contains_set(set) => Iin2::PARAMETER_ERROR,
            254 => self.selection.push(Selected::all(set)),
            255 => self.selection.push(Selected::single(set, 255)),
            _ => match self.map.get(set, var) {
                Ok(_) => self.selection.push(Selected::single(set, var)),
                Err(err) => err.into(),
            },
        }
    }

    /// Log the selections refused since the selection was cleared, because it was full
    pub(crate) fn log_refused<L: ReadLog>(&self) {
        let refused = self.selection.refused;
        if refused > 0 {
            L::attr_selection_full(self.selection.selected.max(), refused);
        }
    }
}
