// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use dnp3_core::driver::LinkIdentity;
use dnp3_core::master::{Master, StreamMasterSetup};

use super::driver::{Core, Driver};
use crate::link::LinkErrorMode;
use crate::master::messages::Message;
use crate::master::{MasterApplication, MasterChannelConfig};
use crate::phys::PhysLayer;
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// Thin Tokio driver wiring [`Master`] to a [`PhysLayer`] and the handles' messages.
pub(crate) struct MasterTask<A: MasterApplication> {
    core: Core<A>,
    driver: Driver<A>,
}

impl<A: MasterApplication> MasterTask<A> {
    /// A master on a stream with no associations yet, whose link layer treats a malformed frame
    /// as `error_mode` says
    pub(crate) fn new(
        initial_state: Enabled,
        error_mode: LinkErrorMode,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message<A>>,
    ) -> Self {
        let clock = TokioClock::new();
        let setup = StreamMasterSetup::new();
        let core = Master::stream(&config.master, setup, error_mode, clock.now());
        Self::with_core(initial_state, clock, core, config, messages)
    }

    /// A master running `core`, built at the time `clock` tells, on `clock`
    pub(crate) fn with_core(
        enabled: Enabled,
        clock: TokioClock,
        mut core: Core<A>,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message<A>>,
    ) -> Self {
        core.set_decode_level(config.decode_level.core());
        let driver = Driver::new(clock, messages, enabled, config.decode_level.physical);
        Self { core, driver }
    }

    pub(crate) fn enabled(&self) -> Enabled {
        self.driver.enabled()
    }

    /// Run a session of the master until an error or shutdown occurs, then end it: the task in
    /// progress fails with what stopped it, and the queued requests do too, unless the task's
    /// callbacks requested shutdown. Then the handles' queued requests fail first, and the
    /// associations' with `Shutdown`, an order that holds when this future runs to completion. A
    /// connection identified by the link `identity` it received first starts with its header.
    ///
    /// Dropping this future ends the session as shut down, as dropping the core's session does,
    /// except for a task whose input is being handled, its future awaiting an application
    /// callback: that future goes with it, so its requester is told only by its promise being
    /// dropped, and the application isn't told the task failed.
    pub(crate) async fn run(
        &mut self,
        io: &mut PhysLayer,
        identity: Option<LinkIdentity>,
    ) -> RunError {
        let session = self
            .core
            .begin_session(identity, self.driver.now_monotonic());
        self.driver.run(io, session).await
    }

    /// Process received master messages while there is no session
    pub(crate) async fn process_next_message(&mut self) -> Result<(), StopReason> {
        self.driver.next_message(&mut self.core).await
    }

    /// True once shutdown is requested, or every handle is dropped
    pub(crate) fn is_shutdown(&self) -> bool {
        self.driver.is_shutdown()
    }

    /// An observer of the shutdown signal, for waits outside the session
    pub(crate) fn shutdown_listener(&self) -> ShutdownListener {
        self.driver.shutdown_listener()
    }

    /// End the task for good: drain the request queue, so every queued request fails. Between
    /// sessions the associations have none queued
    pub(crate) async fn finish(self) {
        self.driver.close_and_drain().await;
    }
}
