// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Once the operations are done, the harness reads and confirms every event the outstations
//! still hold, so it can check that each event was cleared or discarded

use std::collections::VecDeque;

use super::case::{Header, STATIONS};
use super::channel::{Channel, ChannelSession};
use super::harness::{Harness, RunOf};
use super::observer::SentResponse;
use crate::wire::{Control, READ};

/// How often the drain reads an outstation's events before it gives up
const DRAIN_ROUNDS: usize = 4;

/// How many confirms the drain sends in a row before it gives up: more than the fragments of the
/// largest event buffer
const DRAIN_CONFIRMS: usize = 1024;

/// How much time passes after each round of the drain, in milliseconds: past any confirm timeout
/// and the longest unsolicited hold
const DRAIN_WAIT: u64 = 70_000;

impl Harness {
    /// Read and confirm the events the outstations hold, in a session of their own. ORACLE:
    /// every event created is then cleared or was discarded
    pub(super) fn drain(&mut self, channel: &mut Channel) {
        let mut session = channel.begin_session(None);
        self.begin_session(None);
        self.run(&mut session, &[], RunOf::Other);
        for station in 0..STATIONS.len() {
            self.drain_station(&mut session, station);
        }
        for station in 0..STATIONS.len() {
            self.observer().record(station).events.assert_drained();
        }
    }

    fn drain_station(&mut self, session: &mut ChannelSession<'_>, station: usize) {
        for _ in 0..DRAIN_ROUNDS {
            if !self.observer().record(station).events.any_outstanding() {
                return;
            }
            self.confirm_all(session);
            let events = [Header::Class(1), Header::Class(2), Header::Class(3)];
            let request = self.next_request(READ, &events, STATIONS[station]);
            self.send_request(session, request);
            self.confirm_all(session);
            // in one step, so the confirms after it see what the wait brings
            self.jump(session, DRAIN_WAIT);
        }
    }

    /// Confirm each response of the last run that asks for it, and each that those confirms bring
    fn confirm_all(&mut self, session: &mut ChannelSession<'_>) {
        let mut pending: VecDeque<SentResponse> = VecDeque::new();
        pending.extend(self.observer().sent().iter().filter(|x| x.control.con));
        for _ in 0..DRAIN_CONFIRMS {
            let Some(sent) = pending.pop_front() else {
                return;
            };
            let control = Control::confirm(sent.control.seq, sent.control.uns);
            self.send_confirm(session, sent.station, control);
            pending.extend(self.observer().sent().iter().filter(|x| x.control.con));
        }
    }
}
