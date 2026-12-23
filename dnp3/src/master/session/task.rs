// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;

use dnp3_core::driver::LinkIdentity;
use dnp3_core::master::{Master, MasterSetup};

use super::driver::{Core, Driver};
use crate::app::{Period, Shutdown};
use crate::link::LinkErrorMode;
use crate::master::messages::Message;
use crate::master::{MasterApplication, MasterChannelConfig};
use crate::phys::PhysLayer;
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::{RunError, StopReason};
use crate::util::run_state::RunObserver;

/// Thin Tokio driver wiring [`Master`] to a [`PhysLayer`] and the handles' messages.
pub(crate) struct MasterRunner<A: MasterApplication> {
    core: Core<A>,
    driver: Driver<A>,
}

impl<A: MasterApplication> MasterRunner<A> {
    /// A master on a stream with no associations yet, whose link layer treats a malformed frame
    /// as `error_mode` says
    pub(crate) fn new(
        error_mode: LinkErrorMode,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message<A>>,
    ) -> Self {
        let core = Master::stream(&config.master, MasterSetup::new(), error_mode);
        Self::with_core(core, config.write_timeout, messages)
    }

    /// A master running `core` on a clock that starts now
    pub(crate) fn with_core(
        core: Core<A>,
        write_timeout: Period,
        messages: RequestReceiver<Message<A>>,
    ) -> Self {
        let driver = Driver::new(TokioClock::new(), messages, write_timeout);
        Self { core, driver }
    }

    /// Run a session of the master on `io` until an error or a stop occurs, then close `io` and
    /// end the session: settle the task in progress, as `Session::end` does, failing it with what
    /// stopped it unless its final response, or the fragment its read handler aborted a read on,
    /// was processed, then fail the queued requests. A connection identified by the link
    /// `identity` it received first starts with its header.
    ///
    /// Returns what stopped the session. An I/O or link failure becomes a shutdown if one is
    /// pending once the session has ended, as when the failed task's callbacks requested it, so
    /// the connection doesn't wait to retry. [`Self::finish`] fails the handles' queued requests.
    ///
    /// Dropping this future ends the session as shut down, as dropping the core's session does,
    /// except for a task whose input is being handled, its future awaiting an application
    /// callback: that future goes with it, so its requester is told only by its promise being
    /// dropped, and the application isn't told the task failed.
    // an `async fn` would hold `io` twice
    pub(crate) fn run(
        &mut self,
        io: PhysLayer,
        identity: Option<LinkIdentity>,
    ) -> impl Future<Output = RunError> + '_ {
        async move {
            let mut session = self.core.begin_session(identity);
            let Err(err) = self.driver.run_until_stopped(io, &mut session).await;
            session.end(err.into());
            match err {
                RunError::Link(_) | RunError::Io(_)
                    if self.run_state().stop() == Some(StopReason::Shutdown) =>
                {
                    RunError::Stop(StopReason::Shutdown)
                }
                // what stopped the session is reported as it is: after a disable the listener
                // hears `Disabled`, and the wait to be enabled then sees the shutdown
                _ => err,
            }
        }
    }

    /// The channel's run state
    pub(crate) fn run_state(&mut self) -> &mut RunObserver {
        self.driver.run_state()
    }

    /// The channel's run state, and the processing of the handles' messages while there is no
    /// session, which completes once every handle is gone
    pub(crate) fn offline(&mut self) -> (&mut RunObserver, impl Future<Output = Shutdown> + '_) {
        self.driver.offline(&mut self.core)
    }

    /// End the task for good: drain the request queue, so every queued request fails. Between
    /// sessions the associations have none queued
    // an `async fn` would add 432 bytes to the future of a serial or UDP master
    pub(crate) fn finish(self) -> impl Future<Output = ()> {
        let Self { core, driver } = self;
        async move {
            driver.close_and_drain().await;
            // the core drops after the queue drains, as it did
            drop(core);
        }
    }
}

#[cfg(test)]
mod test_access {
    use super::*;
    use dnp3_core::decode::DecodeLevel;

    impl<A: MasterApplication> MasterRunner<A> {
        /// The level the core logs at
        pub(in crate::master::session) fn core_level(&mut self) -> DecodeLevel {
            self.core.manage().decode_level()
        }
    }
}
