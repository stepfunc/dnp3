// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What the harness sent each outstation in a session, which bounds what a run may make it do

use super::channel::SELECT_TIMEOUT;
use super::observer::Observer;
use crate::wire::{CONFIRM, READ, SELECT};

/// What each outstation of the channel was sent in the session
#[derive(Default)]
pub(crate) struct Requests {
    stations: [Asked; 2],
}

/// What one outstation was sent in the session
#[derive(Copy, Clone, Default)]
struct Asked {
    /// the sequences of the READs it was sent, a bit for each
    reads: u16,
    /// when it was last sent a SELECT, in milliseconds
    selected_at: Option<u64>,
    /// whether the run confirms the last response it sent that asked for a confirm
    confirmed: bool,
}

impl Requests {
    /// A session begins: what was sent in the last one counts no more
    pub(crate) fn begin_session(&mut self) {
        *self = Self::default();
    }

    /// `station` may get a request of `function` with `seq` at `millis`, which, if it's a
    /// CONFIRM, confirms the last response that asked for one when `confirms_last`
    pub(crate) fn sent(
        &mut self,
        station: usize,
        function: u8,
        seq: u8,
        millis: u64,
        confirms_last: bool,
    ) {
        let asked = &mut self.stations[station];
        match function {
            CONFIRM => asked.confirmed = confirms_last,
            READ => asked.reads |= 1 << seq,
            SELECT => asked.selected_at = Some(millis),
            _ => {}
        }
    }

    /// ORACLE: in a run at `millis`, an outstation clears events only if the run confirms its
    /// last response that asked for a confirm; it operates a control after its select only
    /// within the select timeout of a SELECT sent in the session; and outside the run of a
    /// request, the first fragment of a response built now has the sequence of a READ the
    /// outstation was sent in the session, as a deferred READ's does
    pub(crate) fn check_run(&self, observer: &Observer, millis: u64, request_run: bool) {
        for (station, asked) in self.stations.iter().enumerate() {
            let record = observer.record(station);
            if record.events.cleared_any_in_run() {
                assert!(
                    asked.confirmed,
                    "events cleared with no confirm of the last response"
                );
            }
            if record.operated_after_select {
                assert!(
                    asked
                        .selected_at
                        .is_some_and(|at| millis - at <= SELECT_TIMEOUT),
                    "an operate after a select, with no SELECT within the select timeout"
                );
            }
        }
        if request_run {
            return;
        }
        for sent in observer.sent().iter() {
            if !sent.control.uns && sent.control.fir && sent.fresh {
                assert_ne!(
                    self.stations[sent.station].reads >> sent.control.seq & 1,
                    0,
                    "a response outside a request's run with the sequence of no READ sent"
                );
            }
        }
    }

    /// A run ends: the confirms it carried are done
    pub(crate) fn end_run(&mut self) {
        for asked in &mut self.stations {
            asked.confirmed = false;
        }
    }
}
