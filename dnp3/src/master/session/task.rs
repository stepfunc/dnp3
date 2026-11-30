// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use tracing::Instrument;

use super::core::{MasterCore, Output, Running, Transmit, Work};
use crate::app::parse::options::ParseOptions;
use crate::decode::DecodeLevel;
use crate::link::error::LinkError;
use crate::link::reader::LinkModes;
use crate::master::association::{AssociationMap, MasterClock};
use crate::master::error::TaskErrorKind;
use crate::master::messages::{MasterMsg, Message};
use crate::master::MasterChannelConfig;
use crate::phys::PhysLayer;
use crate::transport::{RealTransport, Transport, TransportReader, TransportWriter};
use crate::util::channel::RequestReceiver;
use crate::util::clock::{MonotonicTime, TokioClock};
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// Thin Tokio driver wiring [`MasterCore`] and a [`Transport`] to a [`PhysLayer`] and the
/// handles' messages.
pub(crate) struct MasterTask<T: Transport = RealTransport> {
    core: MasterCore<TokioClock>,
    driver: Driver<T>,
}

impl MasterTask {
    pub(crate) fn new(
        initial_state: Enabled,
        link_modes: LinkModes,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message>,
    ) -> Self {
        Self::with_associations(
            initial_state,
            AssociationMap::new(),
            link_modes,
            config,
            messages,
        )
    }

    pub(crate) fn with_associations(
        enabled: Enabled,
        associations: AssociationMap<TokioClock>,
        link_modes: LinkModes,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message>,
    ) -> Self {
        Self::with_transport(enabled, associations, link_modes, config, messages)
    }

    pub(crate) fn seed_link(&mut self, seed_data: &[u8]) -> Result<(), LinkError> {
        self.driver.reader.seed_link(seed_data)
    }

    /// Parse with `options` instead of those read when the task was created
    pub(crate) fn set_parse_options(&mut self, options: ParseOptions) {
        self.driver.reader.set_parse_options(options)
    }
}

#[cfg(test)]
impl MasterTask<crate::transport::mock::MockTransport> {
    pub(crate) fn set_rx_frame_info(&mut self, info: crate::link::header::FrameInfo) {
        self.driver.reader.set_rx_frame_info(info);
    }

    pub(crate) fn rx_frame_info(&self) -> crate::transport::mock::reader::RxFrameInfo {
        self.driver.reader.rx_frame_info()
    }
}

impl<T: Transport> MasterTask<T> {
    pub(crate) fn with_transport(
        enabled: Enabled,
        associations: AssociationMap<TokioClock>,
        link_modes: LinkModes,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message>,
    ) -> Self {
        let clock = associations.clock();
        let (reader, writer) = crate::transport::create_transport_layer(
            link_modes,
            crate::link::LinkRole::Master,
            config.master_address,
            config.rx_buffer_size.value(),
        );
        Self {
            core: MasterCore::new(config.tx_buffer_size, associations),
            driver: Driver {
                clock,
                reader,
                writer,
                control: TaskControl {
                    messages,
                    enabled,
                    decode_level: config.decode_level,
                },
            },
        }
    }

    pub(crate) fn enabled(&self) -> Enabled {
        self.driver.control.enabled
    }

    #[cfg(feature = "unstable")]
    pub(crate) fn start(&mut self) {
        self.core.associations().start();
    }

    /// Run the master until an error or shutdown occurs, then reset the transport, and the
    /// associations unless it was shut down, which [`Self::finish`] completes.
    ///
    /// Dropping this future drops the active task without notifying its association, so its
    /// requester sees what a dropped promise or file reader reports, and resets the transport as
    /// returning from it does.
    pub(crate) async fn run(&mut self, io: &mut PhysLayer) -> RunError {
        let mut driver = std::mem::DropGuard::new(&mut self.driver, Driver::reset);
        loop {
            if let Err(err) = driver.step(io, &mut self.core).await {
                return err;
            }
        }
    }

    /// Process received master messages while there is no session
    pub(crate) async fn process_next_message(&mut self) -> Result<(), StopReason> {
        self.driver
            .control
            .next_message(self.core.associations(), false)
            .await
    }

    /// True once shutdown is requested, or every handle is dropped
    pub(crate) fn is_shutdown(&self) -> bool {
        self.driver.control.messages.is_shutdown()
    }

    /// An observer of the shutdown signal, for waits outside the session
    pub(crate) fn shutdown_listener(&self) -> ShutdownListener {
        self.driver.control.messages.listener()
    }

    /// End the task for good: drain the request queue, so every queued request fails, then fail
    /// the associations' requests with `Shutdown`
    ///
    /// Callers run nothing that can reach user code, including logging, between the session
    /// stopping with `Shutdown` and this call.
    pub(crate) async fn finish(self) {
        let Self { mut core, driver } = self;
        driver.control.messages.close_and_drain().await;
        core.reset(TaskErrorKind::Shutdown);
    }
}

/// Tokio I/O, clock, and handle control owned separately from [`MasterCore`] so transmit and wait
/// steps can run while borrows into the core or reader are live.
struct Driver<T: Transport> {
    clock: TokioClock,
    reader: TransportReader<T>,
    writer: TransportWriter<T>,
    control: TaskControl,
}

impl<T: Transport> Driver<T> {
    /// Schedule work and run it, resetting the associations if it fails
    async fn step(
        &mut self,
        io: &mut PhysLayer,
        core: &mut MasterCore<TokioClock>,
    ) -> Result<(), RunError> {
        // a write or a wait sees a shutdown, but a task can fail without either (a poll that
        // can't be formatted), and one that is due again each time would never reach them
        self.check_shutdown()?;
        let (work, span) = core.schedule();
        if let Err(err) = self.run_work(io, core, work).instrument(span).await {
            // a failing task's callbacks can request shutdown: report it instead of the link
            // error, so the connection doesn't retry, and leave the reset to `finish`, which
            // drains the queue first
            self.check_shutdown()?;
            core.reset(err.into());
            return Err(err);
        }
        Ok(())
    }

    fn check_shutdown(&self) -> Result<(), RunError> {
        if self.control.messages.is_shutdown() {
            return Err(RunError::Stop(StopReason::Shutdown));
        }
        Ok(())
    }

    /// Run a task until it ends, or idle once, failing the task if the session ends with it
    async fn run_work(
        &mut self,
        io: &mut PhysLayer,
        core: &mut MasterCore<TokioClock>,
        work: Work,
    ) -> Result<(), RunError> {
        let mut running = match work {
            Work::Task(task) => core.start(task),
            Work::Idle(until) => {
                let mut running = core.idle();
                self.wait(io, until, &mut running).await?;
                running
            }
        };
        let result = self.drive(io, &mut running).await;
        if let Err(err) = result {
            running.fail(err.into());
        }
        result
    }

    async fn drive(
        &mut self,
        io: &mut PhysLayer,
        running: &mut Running<'_, TokioClock>,
    ) -> Result<(), RunError> {
        loop {
            match running.poll() {
                Output::Transmit(tx) => self.transmit(io, tx).await?,
                Output::Wait(deadline) => self.wait(io, Some(deadline), running).await?,
                Output::Schedule => return Ok(()),
            }
        }
    }

    async fn transmit(
        &mut self,
        io: &mut PhysLayer,
        tx: Transmit<'_, TokioClock>,
    ) -> Result<(), RunError> {
        let write = self
            .writer
            .write_outbound(io, self.control.decode_level, tx.outbound());
        // a write can block on a peer that stops reading. Unlike the outstation's, it can't process
        // other handle messages: the fragment borrows the running task, and with it the
        // associations they update. Biased, so a shutdown already requested writes nothing
        tokio::select! {
            biased;
            _ = self.control.messages.wait_for_shutdown() => {
                return Err(RunError::Stop(StopReason::Shutdown));
            }
            res = write => res?,
        }
        tx.sent();
        Ok(())
    }

    /// Wait for the next handle message, the deadline, or something read from the transport, and
    /// process what was read
    async fn wait(
        &mut self,
        io: &mut PhysLayer,
        deadline: Option<MonotonicTime>,
        running: &mut Running<'_, TokioClock>,
    ) -> Result<(), RunError> {
        let level = self.control.decode_level;
        // biased, so a handle message, and with it a shutdown, wins over input or a deadline
        tokio::select! {
            biased;
            res = self.control.next_message(running.associations(), true) => {
                res?;
                return Ok(());
            }
            _ = self.clock.sleep_until(deadline) => return Ok(()),
            res = self.reader.read(io, level) => res?,
        }
        if let Some(input) = self.reader.pop_response(level.application) {
            running.handle_input(input).await;
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.writer.reset();
        self.reader.reset();
    }
}

/// Handle-driven control state kept separate from I/O so `tokio::select!` can borrow it alongside
/// reads and writes.
struct TaskControl {
    messages: RequestReceiver<Message>,
    enabled: Enabled,
    decode_level: DecodeLevel,
}

impl TaskControl {
    /// Receive and process the next handle message. While connected, a master message that leaves
    /// communication disabled stops the session
    async fn next_message<C: MasterClock>(
        &mut self,
        associations: &mut AssociationMap<C>,
        is_connected: bool,
    ) -> Result<(), StopReason> {
        match self.messages.receive().await? {
            Message::Master(msg) => {
                self.process_master_message(msg, associations);
                if is_connected && self.enabled != Enabled::Yes {
                    return Err(StopReason::Disable);
                }
            }
            Message::Association(msg) => {
                if let Ok(association) = associations.get_mut(msg.address) {
                    association.process_message(msg.details, is_connected);
                } else {
                    msg.on_association_failure();
                }
            }
        }
        Ok(())
    }

    fn process_master_message<C: MasterClock>(
        &mut self,
        msg: MasterMsg,
        associations: &mut AssociationMap<C>,
    ) {
        match msg {
            MasterMsg::EnableCommunication(enabled) => {
                match enabled {
                    Enabled::Yes => tracing::info!("communication enabled"),
                    Enabled::No => tracing::info!("communication disabled"),
                }
                self.enabled = enabled;
            }
            MasterMsg::AddAssociation(address, config, callbacks, promise) => {
                promise.complete(
                    associations
                        .register(address, config, callbacks)
                        .map_err(Into::into),
                );
            }
            MasterMsg::RemoveAssociation(address) => {
                associations.remove(address);
            }
            MasterMsg::SetDecodeLevel(level) => {
                self.decode_level = level;
            }
            MasterMsg::GetDecodeLevel(promise) => {
                promise.complete(Ok(self.decode_level));
            }
        }
    }
}
