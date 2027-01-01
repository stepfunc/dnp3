// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::state::SessionState;
use crate::app::RequestHeader;
use crate::app::parse::options::ParseOptions;
use crate::driver::PhysAddr;
use crate::link::EndpointAddress;
use crate::outstation::config::{OutstationConfig, SessionConfig};
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::OutstationApplication;
use crate::transport::FragmentAddr;
use crate::util::clock::MonotonicTime;

/// Protocol state, database access, handlers, and the time of the current call, owned by a
/// [`super::station::Station`] separately from its active [`super::phase::Phase`] and response
/// [`super::response::Slots`].
pub(super) struct SessionContext<A, D> {
    pub(super) config: SessionConfig,
    pub(super) parse_options: ParseOptions,
    /// Where unsolicited responses and link status requests go, read for each of their frames.
    /// Its link address changes only when a communication session begins, and the end of the
    /// session before dropped any staged transmission, so a transmission's frames all go to the
    /// same place
    pub(super) destination: FragmentAddr,
    pub(super) state: SessionState,
    pub(super) db: D,
    pub(super) application: A,
    /// The time passed to the call in progress
    pub(super) now: MonotonicTime,
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<A: OutstationApplication, D: DatabaseAccess> SessionContext<A, D> {
    pub(super) fn new(
        config: &OutstationConfig,
        remote: PhysAddr,
        mut db: D,
        application: A,
        now: MonotonicTime,
    ) -> Self {
        // only the limit is read in the access, which may be a critical section: the READ header
        // queue is allocated after it
        let max_read_selection = db.with_database(|db| db.max_read_selection());
        let state = SessionState::new(max_read_selection, config.support_unsolicited);
        let destination = FragmentAddr {
            link: config.session.master_address,
            phys: remote,
        };
        Self {
            config: config.session,
            parse_options: config.parse_options(),
            destination,
            state,
            db,
            application,
            now,
        }
    }

    /// Take the time of a call. A selection that a SELECT made since the last
    /// call starts its timeout now, after the select callbacks completed.
    pub(super) fn enter(&mut self, now: MonotonicTime) {
        self.now = now;
        self.state.selection.start(now);
    }

    /// True once now has reached `target`
    pub(super) fn has_reached(&self, target: MonotonicTime) -> bool {
        self.now >= target
    }

    /// Reset the session state and the database, as when a session ends
    pub(super) fn reset(&mut self) {
        self.reset_database();
        self.state.reset();
    }

    /// Re-arm the events and selections the session left in the database
    pub(super) fn reset_database(&mut self) {
        self.db.with_database(|db| db.reset());
    }

    pub(super) fn required_master_address(&self) -> Option<EndpointAddress> {
        (!self.config.respond_to_any_master).then_some(self.destination.link)
    }

    /// Clear written events on confirmation: `begin_confirm` and `end_confirm` run outside the
    /// database lock, while `event_cleared` runs inside it.
    ///
    /// After a response's `last` fragment is confirmed, any selected events that didn't fit are
    /// released. Earlier fragments keep the selection for the next fragment.
    pub(super) async fn clear_written_events(&mut self, last: bool) {
        self.application.begin_confirm();
        let application = &mut self.application;
        let remaining = self.db.with_database(|db| {
            let remaining = db.clear_written_events(|id| application.event_cleared(id));
            if last {
                db.reset();
            }
            remaining
        });
        self.application.end_confirm(remaining).await;
    }

    /// Report the confirm of `header`, which isn't one the outstation waits for, and ignore it
    pub(super) fn on_unexpected_confirm(&mut self, header: RequestHeader) {
        let (uns, seq) = (header.control.uns, header.control.seq);
        self.application.on_unexpected_confirm(uns, seq);
        let kind = if uns { "unsolicited" } else { "solicited" };
        warn!(
            "ignoring unexpected {kind} confirm with seq: {}",
            seq.value()
        );
    }
}
