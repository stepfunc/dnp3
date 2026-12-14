// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The events of an outstation's database, as the harness knows them: from what its updates
//! returned, and from the events the outstation reported clearing

use std::collections::{BTreeMap, BTreeSet};

use dnp3_core::outstation::database::UpdateInfo;

#[derive(Default)]
pub(crate) struct Events {
    /// events created, and neither cleared nor discarded, with the class of each, 1 to 3
    outstanding: BTreeMap<u64, u8>,
    /// events cleared or discarded
    gone: BTreeSet<u64>,
    /// how many events the outstation cleared since the run began
    cleared_in_run: usize,
    /// whether an update has discarded an event
    ever_discarded: bool,
    /// whether an update has discarded an event since the outstation last cleared one, which is
    /// what can make room in a full class
    discarded_since_clear: bool,
}

impl Events {
    /// Record what an update of a point of `class` did. ORACLE: a new event's id is new, and an
    /// event an update discards was outstanding
    pub(crate) fn updated(&mut self, info: UpdateInfo, class: u8) {
        match info {
            UpdateInfo::NoPoint | UpdateInfo::NoEvent => {}
            UpdateInfo::Created(id) => self.created(id, class),
            UpdateInfo::Overflow { created, discarded } => {
                self.created(created, class);
                self.finish(discarded, "discarded");
                self.ever_discarded = true;
                self.discarded_since_clear = true;
            }
        }
    }

    /// The outstation cleared the confirmed event `id`. ORACLE: it was outstanding
    pub(crate) fn cleared(&mut self, id: u64) {
        self.finish(id, "cleared");
        self.cleared_in_run += 1;
        self.discarded_since_clear = false;
    }

    /// A run of the channel begins
    pub(crate) fn begin_run(&mut self) {
        self.cleared_in_run = 0;
    }

    /// Whether the outstation cleared an event in this run
    pub(crate) fn cleared_any_in_run(&self) -> bool {
        self.cleared_in_run > 0
    }

    /// Whether the buffer may hold events: some created haven't been cleared or discarded
    pub(crate) fn any_outstanding(&self) -> bool {
        !self.outstanding.is_empty()
    }

    /// Whether the buffer may hold events of `class`
    pub(crate) fn any_outstanding_of(&self, class: u8) -> bool {
        self.outstanding.values().any(|x| *x == class)
    }

    pub(crate) fn ever_discarded(&self) -> bool {
        self.ever_discarded
    }

    /// Whether an update discarded an event, and the outstation hasn't cleared one since
    pub(crate) fn discarded_since_clear(&self) -> bool {
        self.discarded_since_clear
    }

    /// ORACLE: every event created was cleared or discarded
    pub(crate) fn assert_drained(&self) {
        assert!(
            self.outstanding.is_empty(),
            "events never cleared or discarded: {:?}",
            self.outstanding.keys()
        );
    }

    fn created(&mut self, id: u64, class: u8) {
        assert!(
            !self.gone.contains(&id) && self.outstanding.insert(id, class).is_none(),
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
