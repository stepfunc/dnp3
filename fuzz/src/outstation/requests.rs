// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What the harness sent each outstation in a session, which bounds what a run may make it do

use super::observer::Observer;
use crate::wire::{CONFIRM, OPERATE, READ, SELECT};

/// What each outstation of the channel was sent in the session
pub(crate) struct Requests {
    stations: [Asked; 2],
    /// how long a selection lasts, in milliseconds
    select_timeout: u64,
    /// the most controls of one request the application is passed, if there's a limit
    max_controls: Option<usize>,
}

/// A request an outstation may get
pub(crate) struct Incoming<'a> {
    /// its function, if the fragment is long enough to have one
    pub(crate) function: Option<u8>,
    /// its sequence, if the fragment is long enough to have one
    pub(crate) seq: Option<u8>,
    /// its objects, if the harness knows the whole fragment
    pub(crate) objects: Option<&'a [u8]>,
    /// whether, if it's a CONFIRM, it confirms the last response that asked for one
    pub(crate) confirms_last: bool,
}

/// The SELECTs whose selection an OPERATE may match: those since the last one with another
/// sequence, as a SELECT that repeats a sequence with other objects may be discarded
#[derive(Clone, Default)]
enum Selects {
    Known(Vec<(u8, Vec<u8>)>),
    #[default]
    Unknown,
}

/// What one outstation was sent in the session
#[derive(Clone, Default)]
struct Asked {
    /// the sequences of the READs it was sent, a bit for each
    reads: u16,
    /// when it was last sent a SELECT, in milliseconds
    selected_at: Option<u64>,
    /// whether the run confirms the last response it sent that asked for a confirm
    confirmed: bool,
    /// the SELECTs whose selection an OPERATE may match
    selects: Selects,
    /// the sequence and objects of the OPERATE the run delivers it, or `Some(None)` if it may
    /// deliver one the harness doesn't know whole, or several
    operate_in_run: Option<Option<(u8, Vec<u8>)>>,
    /// how many requests the run may deliver it
    delivered_in_run: usize,
}

impl Requests {
    pub(crate) fn new(select_timeout: u64, max_controls: Option<u8>) -> Self {
        Self {
            stations: Default::default(),
            select_timeout,
            max_controls: max_controls.map(usize::from),
        }
    }

    /// A session begins: what was sent in the last one counts no more
    pub(crate) fn begin_session(&mut self) {
        self.stations = Default::default();
    }

    /// `station` may get `request` at `millis`
    pub(crate) fn sent(&mut self, station: usize, request: &Incoming<'_>, millis: u64) {
        let asked = &mut self.stations[station];
        let is = |code: u8| request.function.is_none_or(|x| x == code);
        let exact = |code: u8| {
            let seq = request.seq?;
            let objects = request.objects?;
            (request.function == Some(code)).then(|| (seq, objects.to_vec()))
        };
        asked.delivered_in_run += 1;
        if is(CONFIRM) {
            asked.confirmed |= request.confirms_last;
        }
        if is(READ) {
            asked.reads |= request.seq.map_or(u16::MAX, |seq| 1 << seq);
        }
        if is(SELECT) {
            asked.selected_at = Some(millis);
            match (exact(SELECT), &mut asked.selects) {
                (Some(select), Selects::Known(selects))
                    if selects.last().is_some_and(|x| x.0 == select.0) =>
                {
                    selects.push(select);
                }
                (Some(select), selects) => *selects = Selects::Known(vec![select]),
                (None, selects) => *selects = Selects::Unknown,
            }
        }
        if is(OPERATE) {
            asked.operate_in_run = match asked.operate_in_run {
                None => Some(exact(OPERATE)),
                Some(_) => Some(None),
            };
        }
    }

    /// ORACLE: in a run at `millis`, an outstation clears events only if the run confirms its
    /// last response that asked for a confirm, and no more than the responses it may confirm
    /// carried, if the harness walked them; it operates a control after its select only in
    /// the run of an OPERATE, within the select timeout of a SELECT sent in the session, and an
    /// OPERATE the harness knows whole has the objects of a SELECT it may match and the sequence
    /// after it; it passes the application no more controls than the limit for each request the
    /// run may deliver; and outside the run of a request, the first fragment of a response built
    /// now has the sequence of a READ the outstation was sent in the session, as a deferred
    /// READ's does
    pub(crate) fn check_run(&self, observer: &Observer, millis: u64, request_run: bool) {
        for (station, asked) in self.stations.iter().enumerate() {
            let record = observer.record(station);
            let cleared = record.events.cleared_in_run();
            if cleared > 0 {
                assert!(
                    asked.confirmed,
                    "events cleared with no confirm of the last response"
                );
            }
            if let Some(carried) = observer.confirmable(station) {
                assert!(
                    cleared <= carried,
                    "a confirm cleared {cleared} events, of responses that carried {carried}"
                );
            }
            if let Some(max) = self.max_controls {
                assert!(
                    record.controls_in_run <= max * asked.delivered_in_run,
                    "{} controls passed to the application, from {} requests, limit {max}",
                    record.controls_in_run,
                    asked.delivered_in_run
                );
            }
            if record.operated_after_select {
                assert!(
                    asked.operate_in_run.is_some(),
                    "a control operated after its select in a run with no OPERATE"
                );
                if let (Some(Some((seq, objects))), Selects::Known(selects)) =
                    (&asked.operate_in_run, &asked.selects)
                {
                    assert!(
                        selects
                            .iter()
                            .any(|x| (x.0 + 1) & 0x0F == *seq && x.1 == *objects),
                        "an OPERATE with seq {seq} operated, matching no SELECT"
                    );
                }
                assert!(
                    asked
                        .selected_at
                        .is_some_and(|at| millis - at <= self.select_timeout),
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
            asked.operate_in_run = None;
            asked.delivered_in_run = 0;
        }
    }
}
