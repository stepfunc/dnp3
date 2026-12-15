// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The events of an outstation's database, as the harness knows them: from what its updates
//! returned, and from the events the outstation reported clearing

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use dnp3_core::outstation::database::{EventMode, UpdateInfo};
use dnp3_core::outstation::ClassCount;

use crate::wire::EventObject;

/// The event groups of binary and double-bit inputs
const BINARY: u8 = 2;
const DOUBLE_BIT: u8 = 4;

pub(crate) struct Events {
    /// the events classes 1, 2 and 3 buffer
    max: [u16; 3],
    /// whether each event's class is the class the harness gave its point, which holds while the
    /// outstations refuse ASSIGN_CLASS
    classes_fixed: bool,
    /// events created, and neither cleared nor discarded
    outstanding: BTreeMap<u64, Outstanding>,
    /// events cleared or discarded
    gone: BTreeSet<u64>,
    /// how many events the outstation cleared since the run began
    cleared_in_run: usize,
    /// whether an update has discarded an event
    ever_discarded: bool,
    /// whether an update has discarded an event since the outstation last cleared one, which is
    /// what can make room in a full class
    discarded_since_clear: bool,
    /// whether an update has discarded an event since the outstation last cleared one or sent a
    /// response: only a response can drop an event too large to send
    discard_unreported: bool,
}

/// An event an update may create
#[derive(Clone)]
pub(crate) struct Outstanding {
    /// 0 to 3, where 0 is no class, which creates no event
    pub(crate) class: u8,
    /// whether it's too large for an empty fragment of a response buffer, so the outstation
    /// drops it, without a callback, when a response meets it: it may be gone
    pub(crate) unsendable: bool,
    /// what a response carries of it, sent by default
    pub(crate) object: EventObject,
}

impl Events {
    pub(crate) fn new(max: [u16; 3], classes_fixed: bool) -> Self {
        Self {
            max,
            classes_fixed,
            outstanding: BTreeMap::new(),
            gone: BTreeSet::new(),
            cleared_in_run: 0,
            ever_discarded: false,
            discarded_since_clear: false,
            discard_unreported: false,
        }
    }

    /// Record what an update in `mode` did, which may have created `event`. ORACLE: a new
    /// event's id is new, and an event an update discards was outstanding; a suppressed update
    /// creates no event; while classes are fixed, an update makes room only in a full class, by
    /// discarding the class's oldest event that may still be buffered, and creates one only in a
    /// class that buffers events, which a forced update of a point always does. A class holds
    /// at least its outstanding events that can be sent, and at most all its outstanding events
    pub(crate) fn updated(&mut self, info: UpdateInfo, mode: EventMode, event: Outstanding) {
        let class = event.class;
        let created = matches!(info, UpdateInfo::Created(_) | UpdateInfo::Overflow { .. });
        if mode == EventMode::Suppress {
            assert!(!created, "a suppressed update created an event: {info:?}");
        }
        if mode == EventMode::Force && self.classes_fixed && info != UpdateInfo::NoPoint {
            assert_eq!(
                created,
                self.buffers(class),
                "a forced update of a point of class {class} buffering {}: {info:?}",
                self.max_of(class)
            );
        }
        match info {
            UpdateInfo::NoPoint | UpdateInfo::NoEvent => {}
            UpdateInfo::Created(id) => {
                if self.classes_fixed {
                    let (least, _) = self.count_of(class);
                    assert!(
                        least < self.max_of(class),
                        "event {id} created in class {class}, which holds at least {least} of {}",
                        self.max_of(class)
                    );
                }
                self.created(id, event);
            }
            UpdateInfo::Overflow { created, discarded } => {
                if self.classes_fixed {
                    self.check_discarded(discarded, class);
                }
                self.created(created, event);
                self.finish(discarded, "discarded");
                self.ever_discarded = true;
                self.discarded_since_clear = true;
                self.discard_unreported = true;
            }
        }
    }

    /// The outstation cleared the confirmed event `id`. ORACLE: it was outstanding
    pub(crate) fn cleared(&mut self, id: u64) {
        self.finish(id, "cleared");
        self.cleared_in_run += 1;
        self.discarded_since_clear = false;
        self.discard_unreported = false;
    }

    /// The outstation sent a response
    pub(crate) fn responded(&mut self) {
        self.discard_unreported = false;
    }

    /// A run of the channel begins
    pub(crate) fn begin_run(&mut self) {
        self.cleared_in_run = 0;
    }

    /// How many events the outstation cleared in this run
    pub(crate) fn cleared_in_run(&self) -> usize {
        self.cleared_in_run
    }

    /// Whether an event created in `class` stays in it and is buffered: an update of a point of
    /// the class that detects a change creates one
    pub(crate) fn buffers(&self, class: u8) -> bool {
        self.classes_fixed && self.max_of(class) > 0
    }

    /// The events of a fragment built now, to match to outstanding ones in the order the
    /// fragment carries them
    pub(crate) fn matching(&self) -> Matching<'_> {
        Matching {
            events: self,
            used: HashSet::new(),
            binary: None,
            points: HashMap::new(),
        }
    }

    /// Whether the buffer may hold events: some created haven't been cleared or discarded
    pub(crate) fn any_outstanding(&self) -> bool {
        !self.outstanding.is_empty()
    }

    /// Whether a response may report events of `class`: an event of the class, or of any class
    /// if ASSIGN_CLASS may have moved points, is outstanding
    pub(crate) fn may_report(&self, class: u8) -> bool {
        if self.classes_fixed {
            self.outstanding.values().any(|x| x.class == class)
        } else {
            self.any_outstanding()
        }
    }

    pub(crate) fn ever_discarded(&self) -> bool {
        self.ever_discarded
    }

    /// Whether a response must report an overflow: an update discarded an event, and since then
    /// the outstation hasn't cleared one, nor sent a response while it may have held an event
    /// too large to send, whose drop can also make room in a full class
    pub(crate) fn overflow_due(&self) -> bool {
        let none_unsendable = self.outstanding.values().all(|x| !x.unsendable);
        self.discard_unreported || (self.discarded_since_clear && none_unsendable)
    }

    /// Whether the buffer holds events that can be sent, which a READ and its confirms clear
    pub(crate) fn any_owed(&self) -> bool {
        self.outstanding.values().any(|x| !x.unsendable)
    }

    /// ORACLE: every event created was cleared or discarded, or may have been dropped as too
    /// large to send
    pub(crate) fn assert_drained(&self) {
        let owed: Vec<_> = self
            .outstanding
            .iter()
            .filter(|(_, x)| !x.unsendable)
            .map(|(id, _)| id)
            .collect();
        assert!(
            owed.is_empty(),
            "events never cleared or discarded: {owed:?}"
        );
    }

    /// ORACLE: while classes are fixed, the events a confirm leaves in each class are at least
    /// its outstanding events that can be sent, and at most all its outstanding events
    pub(crate) fn check_remaining(&self, remaining: ClassCount) {
        if !self.classes_fixed {
            return;
        }
        let counts = [
            remaining.num_class_1,
            remaining.num_class_2,
            remaining.num_class_3,
        ];
        for (class, count) in (1..).zip(counts) {
            let (least, most) = self.count_of(class);
            assert!(
                (least..=most).contains(&count),
                "a confirm left {count} events in class {class}, which holds {least} to {most}"
            );
        }
    }

    /// ORACLE: an event discarded to make room in a full `class` is its oldest that may still be
    /// buffered, and the class was full: it held at least its events that can be sent, and at most
    /// all its outstanding events
    fn check_discarded(&self, discarded: u64, class: u8) {
        let max = self.max_of(class);
        let (least, most) = self.count_of(class);
        assert!(
            max > 0 && least <= max && max <= most,
            "event {discarded} discarded from class {class} of {max}, which holds {least} to {most}"
        );
        let mut older = self
            .outstanding
            .range(..discarded)
            .map(|(_, x)| x)
            .filter(|x| x.class == class);
        assert!(
            self.outstanding.get(&discarded).map(|x| x.class) == Some(class)
                && older.all(|x| x.unsendable),
            "event {discarded} discarded from class {class}, not its oldest"
        );
    }

    /// The least and the most events of `class` the buffer may hold: the outstanding ones that
    /// can be sent, and all the outstanding ones
    fn count_of(&self, class: u8) -> (usize, usize) {
        let of_class = || self.outstanding.values().filter(|x| x.class == class);
        let least = of_class().filter(|x| !x.unsendable).count();
        (least, of_class().count())
    }

    /// The events `class` buffers, or 0 for class 0, which has none
    fn max_of(&self, class: u8) -> usize {
        usize::from(class)
            .checked_sub(1)
            .map_or(0, |x| usize::from(self.max[x]))
    }

    fn created(&mut self, id: u64, event: Outstanding) {
        assert!(
            !self.gone.contains(&id) && self.outstanding.insert(id, event).is_none(),
            "an update created event {id} again"
        );
    }

    fn finish(&mut self, id: u64, how: &str) {
        assert!(
            self.outstanding.remove(&id).is_some(),
            "event {id} {how}, which isn't outstanding (already gone: {})",
            self.gone.contains(&id)
        );
        self.gone.insert(id);
    }
}

/// The events of a fragment built now, matched to outstanding ones in the order the fragment
/// carries them. TB2018-001 orders the binary and double-bit input events of a fragment by
/// their occurrence, whatever their group, variation, index or class (its example answers a poll
/// of classes 1, 2 and 3), and IEEE 1815-2012 5.1.5.1.2 the events of any other point among
/// themselves; events of other types may be grouped by type or mixed
pub(crate) struct Matching<'a> {
    events: &'a Events,
    /// the events matched
    used: HashSet<u64>,
    /// the last binary or double-bit input event matched
    binary: Option<u64>,
    /// the last event of each point matched, by group and index
    points: HashMap<(u8, u16), u64>,
}

impl Matching<'_> {
    /// Match `object`, the next event of the fragment. ORACLE: it's an outstanding event not
    /// matched yet, which occurred after the binary and double-bit input events matched before
    /// it if it's one of them, and after the events of its point matched before it. Of the
    /// events it may be, the first to occur after those is taken, which leaves the most room for
    /// the rest
    pub(crate) fn take(&mut self, object: &EventObject) {
        let binary = matches!(object.group, BINARY | DOUBLE_BIT);
        let point = (object.group, object.index);
        let after = self
            .points
            .get(&point)
            .copied()
            .max(self.binary.filter(|_| binary));
        let mut candidates = self
            .events
            .outstanding
            .iter()
            .filter(|(id, x)| x.object == *object && !self.used.contains(*id))
            .map(|(id, _)| *id)
            .peekable();
        assert!(
            candidates.peek().is_some(),
            "{object:?}, which is no outstanding event"
        );
        let id = candidates
            .find(|id| after.is_none_or(|after| *id > after))
            .unwrap_or_else(|| {
                panic!("{object:?}, which occurred before event {after:?} the fragment carries before it")
            });
        self.used.insert(id);
        self.points.insert(point, id);
        if binary {
            self.binary = Some(id);
        }
    }
}
