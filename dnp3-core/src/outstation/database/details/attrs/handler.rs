// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::AttrSet;
use crate::app::Iin2;
use crate::outstation::database::details::attrs::map::SetMap;
use crate::outstation::database::details::{Visits, WriteProgress};
use crate::outstation::database::read::AttrHeader;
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
}

impl Selection {
    fn push<L: ReadLog>(&mut self, s: Selected) -> Iin2 {
        match self.selected.try_push(s) {
            Ok(()) => Iin2::default(),
            Err(Full) => {
                L::attr_selection_full(self.selected.max());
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

    /// Select the attributes a header asks for, with the sets visited
    ///
    /// Only the all objects variations visit the sets; a specific set is looked up
    pub(crate) fn select<L: ReadLog>(&mut self, header: AttrHeader) -> (Iin2, Visits) {
        match header {
            AttrHeader::All(var) => {
                let selected: fn(AttrSet) -> Selected = match var {
                    // list of variations for every set
                    255 => |set| Selected::single(set, 255),
                    // all attributes in every set
                    254 => Selected::all,
                    _ => {
                        L::attr_variation_with_all_objects(var);
                        return (Iin2::PARAMETER_ERROR, Visits::NONE);
                    }
                };
                let mut iin2 = Iin2::default();
                let mut visits = Visits::NONE;
                for set in self.map.sets() {
                    iin2 |= self.selection.push::<L>(selected(set));
                    visits.increment();
                }
                (iin2, visits)
            }
            AttrHeader::Specific(var, range) => {
                let set = match range.to_attr_set() {
                    Some(x) => x,
                    None => {
                        L::attr_range_unsupported(range);
                        return (Iin2::PARAMETER_ERROR, Visits::NONE);
                    }
                };
                let iin2 = match var {
                    254 => self.selection.push::<L>(Selected::all(set)),
                    255 => self.selection.push::<L>(Selected::single(set, 255)),
                    _ => match self.map.get(set, var) {
                        Ok(_) => self.selection.push::<L>(Selected::single(set, var)),
                        Err(err) => err.into(),
                    },
                };
                (iin2, Visits::NONE)
            }
        }
    }
}
