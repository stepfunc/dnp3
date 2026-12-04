// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::ops::ControlFlow;
use std::pin::pin;
use std::sync::Arc;

use tokio::sync::Notify;
use tracing::Instrument;

use super::core::{Output, OutstationCore};
use super::state::ConfirmWaitInfo;
use crate::decode::DecodeLevel;
use crate::link::{EndpointAddress, LinkConfig, LinkRole};
use crate::outstation::config::*;
use crate::outstation::database::{DatabaseAccess, DatabaseHandle, DatabaseOwner, SilentDatabase};
use crate::outstation::traits::OutstationApplication;
use crate::outstation::OutstationHandle;
use crate::phys::{PhysAddr, PhysLayer};
use crate::transport::{
    Outbound, RealTransport, Transport, TransportData, TransportRead, TransportWriter,
};
use crate::util::channel::RequestReceiver;
use crate::util::clock::{MonotonicClock, MonotonicTime, Now, TokioClock};
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// Thin Tokio driver wiring [`OutstationCore`] and a [`Transport`] to a [`PhysLayer`] and
/// [`DatabaseHandle`].
pub(crate) struct OutstationTask<A: OutstationApplication, T: Transport = RealTransport> {
    core: OutstationCore<A, SilentDatabase>,
    driver: Driver<T>,
}

/// What an outstation session is made from, apart from its transport and handlers: the user's
/// configuration and database, the queue its handle sends to, and its decode level
pub(crate) struct OutstationSetup {
    pub(crate) config: OutstationConfig,
    pub(crate) database: SilentDatabase,
    /// Notified of the changes made through the outstation's database handles
    pub(crate) database_changes: Arc<Notify>,
    /// The database's limit on the headers a READ selects, read while the setup owned the
    /// database, so starting the session doesn't lock it
    pub(crate) max_read_selection: u16,
    pub(crate) messages: RequestReceiver<OutstationMessage>,
    pub(crate) decode_level: DecodeLevel,
}

impl OutstationSetup {
    /// The setup of an outstation with the database of `database`, and the handle that controls it
    pub(crate) fn new(
        config: OutstationConfig,
        mut database: DatabaseOwner,
        decode_level: DecodeLevel,
    ) -> (Self, OutstationHandle) {
        let max_read_selection = database.with_database(|db| db.max_read_selection());
        let handle = DatabaseHandle::from_owner(database);
        let (database, database_changes) = handle.clone().split();
        let (handle, messages) = OutstationHandle::create(handle);
        let setup = Self {
            config,
            database,
            database_changes,
            max_read_selection,
            messages,
            decode_level,
        };
        (setup, handle)
    }
}

impl<A: OutstationApplication, T: Transport> OutstationTask<A, T> {
    /// The session of `setup`, over a transport with `link_config`
    pub(crate) fn with_transport(
        initial_state: Enabled,
        link_config: LinkConfig,
        setup: OutstationSetup,
        application: A,
    ) -> Self {
        let OutstationSetup {
            config,
            database,
            database_changes,
            max_read_selection,
            messages,
            decode_level,
        } = setup;
        let (reader, writer) = T::new(
            link_config,
            LinkRole::Outstation {
                self_address: config.self_address,
            },
            config.outstation_address,
            config.rx_buffer_size.value(),
        );
        let clock = TokioClock::new();
        let core = OutstationCore::new(
            &config,
            database,
            max_read_selection,
            application,
            clock.now(),
        );
        Self {
            core,
            driver: Driver {
                clock,
                reader,
                writer: TransportWriter::new(writer),
                database_changes,
                control: TaskControl {
                    messages,
                    enabled: initial_state,
                    decode_level,
                },
            },
        }
    }

    pub(crate) fn enabled(&self) -> Enabled {
        self.driver.control.enabled
    }

    pub(crate) fn change_master_address(&mut self, address: EndpointAddress) {
        self.core.change_master_address(address);
    }

    /// Where unsolicited responses and link status requests go, such as the remote of a UDP socket
    pub(crate) fn set_destination(&mut self, phys: PhysAddr) {
        self.core.set_destination(phys);
    }

    /// The outstation's own link address
    pub(crate) fn outstation_address(&self) -> EndpointAddress {
        self.core.outstation_address()
    }

    /// True once shutdown is requested, or every handle is dropped
    pub(crate) fn is_shutdown(&self) -> bool {
        self.driver.control.messages.is_shutdown()
    }

    /// An observer of the shutdown signal, for waits outside the session
    pub(crate) fn shutdown_listener(&self) -> ShutdownListener {
        self.driver.control.messages.listener()
    }

    /// Close and drain the request queue once the task has stopped for good
    pub(crate) async fn finish(self) {
        self.driver.control.messages.close_and_drain().await;
    }

    /// Run the outstation task asynchronously until a `RunError` occurs.
    ///
    /// Cancel-safe: per-connection state is re-armed by `DropGuard` on teardown, so
    /// dropping this future tears down exactly as returning from it does.
    pub(crate) async fn run(&mut self, io: &mut PhysLayer) -> RunError {
        let Err(err) = self.run_until(io, std::future::pending::<!>()).await;
        err
    }

    /// Run the outstation task until either a `RunError` occurs or `cancel` resolves while no
    /// `handle_input` call is in flight.
    ///
    /// Writes and idle waits stay cancellable by `cancel` and stop messages, while an in-flight
    /// `handle_input` always finishes before the session switches connections or shuts down.
    pub(crate) async fn run_until<R>(
        &mut self,
        io: &mut PhysLayer,
        cancel: impl Future<Output = R>,
    ) -> Result<R, RunError> {
        let mut task = std::mem::DropGuard::new(self, Self::reset);
        let mut cancel = pin!(cancel);
        // unlike the master's, every step writes or waits, and both see a shutdown
        loop {
            let OutstationTask { core, driver } = &mut *task;
            if let ControlFlow::Break(val) = driver.step(io, core, &mut cancel).await? {
                return Ok(val);
            }
        }
    }

    /// Process received outstation messages while idle without a session.
    pub(crate) async fn process_next_message(&mut self) -> Result<(), StopReason> {
        self.driver.control.next_message().await
    }

    fn reset(&mut self) {
        // Re-arm, don't clear: unconfirmed events return to Unselected for re-delivery.
        self.core.reset();
        self.driver.reset();
    }
}

#[cfg(test)]
impl<A: OutstationApplication> OutstationTask<A, crate::transport::mock::MockTransport> {
    pub(crate) fn set_rx_frame_info(&mut self, info: crate::link::header::FrameInfo) {
        self.driver.reader.set_rx_frame_info(info);
    }

    pub(crate) fn rx_frame_info(&self) -> crate::transport::mock::reader::RxFrameInfo {
        self.driver.reader.rx_frame_info()
    }
}

pub(crate) enum OutstationMessage {
    Enable,
    Disable,
    Configuration(ConfigurationChange),
}

pub(crate) enum ConfigurationChange {
    SetDecodeLevel(DecodeLevel),
}

impl From<ConfigurationChange> for OutstationMessage {
    fn from(x: ConfigurationChange) -> Self {
        OutstationMessage::Configuration(x)
    }
}

/// Tokio I/O, clock, database notifications, and handle control owned separately from
/// [`OutstationCore`] so transmit and wait steps can run while borrows into the core or reader are
/// live.
struct Driver<T: Transport> {
    clock: TokioClock,
    reader: T::Reader,
    writer: TransportWriter<T>,
    database_changes: Arc<Notify>,
    control: TaskControl,
}

impl<T: Transport> Driver<T> {
    /// Poll the core, write what it stages or wait, and hand it any input, unless `cancel`
    /// resolves first
    async fn step<A: OutstationApplication, R, F: Future<Output = R>>(
        &mut self,
        io: &mut PhysLayer,
        core: &mut OutstationCore<A, SilentDatabase>,
        cancel: F,
    ) -> Result<ControlFlow<R>, RunError> {
        let span = confirm_wait_span(core.confirm_wait_info());
        async {
            let app_level = self.control.decode_level.application;
            let clock = self.clock;
            let io_step = async {
                match core.poll(now(clock)) {
                    Output::Transmit(tx) => {
                        self.write(io, tx.outbound()).await?;
                        tx.sent(now(clock));
                        Ok(None)
                    }
                    Output::Wait(deadline) => self.wait(io, deadline).await,
                }
            };

            let input = tokio::select! {
                biased;
                val = cancel => return Ok(ControlFlow::Break(val)),
                res = io_step => res?,
            };

            if let Some(input) = input {
                // In-flight `handle_input` runs to completion before switching TCP
                // connections or shutting down.
                core.handle_input(input, app_level, now(clock)).await;
            }

            Ok(ControlFlow::Continue(()))
        }
        .instrument(span)
        .await
    }

    /// Write what the core staged; the caller commits it with `sent` once this succeeds
    async fn write(&mut self, io: &mut PhysLayer, outbound: Outbound<'_>) -> Result<(), RunError> {
        let level = self.control.decode_level;
        // a write can block on a peer that stops reading. Biased, so a shutdown or disable already
        // requested writes nothing
        let write_result = tokio::select! {
            biased;
            stop = self.control.wait_for_stop() => return Err(stop.into()),
            res = self.writer.write_outbound(io, level, outbound) => res,
        };

        write_result?;
        Ok(())
    }

    /// Wait for the next handle message, timer deadline, incoming fragment, or database change.
    ///
    /// Database wakeups are level-triggered hints: returning `Ok(None)` lets the next
    /// `OutstationCore::poll` re-check whether unsolicited events can be sent.
    async fn wait(
        &mut self,
        io: &mut PhysLayer,
        deadline: Option<MonotonicTime>,
    ) -> Result<Option<TransportData<'_>>, RunError> {
        let level = self.control.decode_level;
        // biased, so a handle message, and with it a shutdown, wins over input or a deadline
        tokio::select! {
            biased;
            res = self.control.next_message() => {
                res?;
                Ok(None)
            }
            _ = self.clock.sleep_until(deadline) => Ok(None),
            res = self.reader.read(io, level) => {
                res?;
                Ok(self.reader.pop())
            }
            _ = self.database_changes.notified() => Ok(None),
        }
    }

    fn reset(&mut self) {
        self.reader.reset();
        self.writer.reset();
    }
}

/// The time to pass the core: the outstation never reads the wall time
fn now(clock: TokioClock) -> Now {
    Now {
        monotonic: clock.now(),
        wall: None,
    }
}

/// The span for a step, naming the confirm the outstation awaits, if any
fn confirm_wait_span(info: Option<ConfirmWaitInfo>) -> tracing::Span {
    match info {
        Some(ConfirmWaitInfo::Solicited(ecsn)) => {
            tracing::info_span!("SolConfirmWait", "ecsn" = ecsn.value())
        }
        Some(ConfirmWaitInfo::Unsolicited(seq)) => {
            tracing::info_span!("UnsolConfirmWait", "seq" = seq.value())
        }
        None => tracing::Span::none(),
    }
}

/// Handle-driven control state kept separate from I/O so `tokio::select!` can borrow it alongside
/// reads and writes.
struct TaskControl {
    messages: RequestReceiver<OutstationMessage>,
    enabled: Enabled,
    decode_level: DecodeLevel,
}

impl TaskControl {
    async fn next_message(&mut self) -> Result<(), StopReason> {
        match self.messages.receive().await? {
            OutstationMessage::Enable => {
                tracing::info!("enable communication");
                self.enabled = Enabled::Yes;
                Ok(())
            }
            OutstationMessage::Disable => {
                tracing::info!("disable communication");
                self.enabled = Enabled::No;
                Err(StopReason::Disable)
            }
            OutstationMessage::Configuration(ConfigurationChange::SetDecodeLevel(level)) => {
                tracing::info!("decode level changed to: {:?}", level);
                self.decode_level = level;
                Ok(())
            }
        }
    }

    async fn wait_for_stop(&mut self) -> StopReason {
        loop {
            if let Err(stop) = self.next_message().await {
                return stop;
            }
        }
    }
}
