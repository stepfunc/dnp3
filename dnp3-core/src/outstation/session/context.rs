// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::Period;

use super::state::SessionState;
use crate::app::parse::options::ParseOptions;
use crate::app::BufferSize;
use crate::driver::PhysAddr;
use crate::link::EndpointAddress;
use crate::outstation::config::{OutstationConfig, UnsolicitedHold};
use crate::outstation::database::read::DeviceObjects;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::OutstationApplication;
use crate::transport::FragmentAddr;
use crate::util::clock::MonotonicTime;

/// Protocol state, database access, handlers, and the time of the current call, owned by a
/// [`super::station::Station`] separately from its active [`super::phase::Phase`] and response
/// [`super::response::Slots`].
pub(super) struct SessionContext<A: OutstationApplication, D: DatabaseAccess> {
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

impl<A: OutstationApplication, D: DatabaseAccess> SessionContext<A, D> {
    pub(super) fn new(
        config: &OutstationConfig,
        remote: PhysAddr,
        mut db: D,
        application: A,
        now: MonotonicTime,
    ) -> Self {
        // only the limit is read in the access, which may be a critical section: the deferred
        // READ's queue is allocated after it
        let max_read_selection = db.with_database(|db| db.max_read_selection());
        let state = SessionState::new(max_read_selection, config.support_unsolicited);
        let destination = FragmentAddr {
            link: config.master_address,
            phys: remote,
        };
        Self {
            config: SessionConfig::from(config),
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

    /// Re-arm the events and selections the session left in the database, and drop the
    /// outstation's own objects that a READ response was still to carry
    pub(super) fn reset_database(&mut self) {
        self.db.with_database(|db| db.reset());
        self.state.device = DeviceObjects::default();
    }

    pub(super) fn required_master_address(&self) -> Option<EndpointAddress> {
        (!self.config.respond_to_any_master).then_some(self.destination.link)
    }

    /// Clear written events on confirmation: `begin_confirm` and `end_confirm` run outside the
    /// database lock, while `event_cleared` runs inside it.
    pub(super) async fn clear_written_events(&mut self) {
        self.application.begin_confirm();
        let application = &mut self.application;
        let remaining = self.db.with_database(|db| {
            db.inner
                .clear_written_events(|id| application.event_cleared(id))
        });
        self.application.end_confirm(remaining).await;
    }
}

pub(super) struct SessionConfig {
    /// the station's own link address, which its frames come from
    pub(super) address: EndpointAddress,
    /// the master a session accepts requests from when `begin_session` names none
    pub(super) master_address: EndpointAddress,
    pub(super) confirm_timeout: Period,
    pub(super) select_timeout: Period,
    pub(super) broadcast: bool,
    pub(super) respond_to_any_master: bool,
    pub(super) max_unsolicited_retries: Option<usize>,
    pub(super) unsolicited_retry_delay: Period,
    pub(super) unsolicited_hold: Option<UnsolicitedHold>,
    /// the size of a solicited response, which bounds the controls of a request by their echo
    pub(super) solicited_buffer_size: BufferSize,
    pub(super) max_controls_per_request: Option<u16>,
    pub(super) max_non_read_headers: u16,
}

impl From<&OutstationConfig> for SessionConfig {
    fn from(config: &OutstationConfig) -> Self {
        SessionConfig {
            address: config.outstation_address,
            master_address: config.master_address,
            confirm_timeout: config.confirm_timeout,
            select_timeout: config.select_timeout,
            broadcast: config.process_broadcast,
            respond_to_any_master: config.respond_to_any_master,
            max_unsolicited_retries: config.max_unsolicited_retries,
            unsolicited_retry_delay: config.unsolicited_retry_delay,
            unsolicited_hold: config.unsolicited_hold,
            solicited_buffer_size: config.solicited_buffer_size,
            max_controls_per_request: config.max_controls_per_request,
            max_non_read_headers: config.max_non_read_headers,
        }
    }
}
