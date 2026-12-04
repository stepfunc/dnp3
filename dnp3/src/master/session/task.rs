// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use tracing::Instrument;

use super::core::{MasterCore, Output, Running, Transmit};
use crate::decode::DecodeLevel;
use crate::link::error::LinkError;
use crate::link::LinkConfig;
use crate::master::association::AssociationMap;
use crate::master::error::TaskErrorKind;
use crate::master::messages::{MasterMsg, Message};
use crate::master::{MasterApplication, MasterChannelConfig};
use crate::phys::PhysLayer;
use crate::transport::{RealTransport, Transport, TransportReader, TransportWriter};
use crate::util::channel::RequestReceiver;
use crate::util::clock::{MonotonicClock, MonotonicTime, Now, TokioClock};
use crate::util::lifecycle::{Enabled, RunError, StopReason};
use crate::util::shutdown::ShutdownListener;

/// Thin Tokio driver wiring [`MasterCore`] and a [`Transport`] to a [`PhysLayer`] and the
/// handles' messages.
pub(crate) struct MasterTask<A: MasterApplication, T: Transport = RealTransport> {
    core: MasterCore<A, TokioClock>,
    driver: Driver<A, T>,
}

impl<A: MasterApplication> MasterTask<A> {
    pub(crate) fn new(
        initial_state: Enabled,
        link_config: LinkConfig,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message<A>>,
    ) -> Self {
        Self::with_associations(
            initial_state,
            AssociationMap::new(),
            link_config,
            config,
            messages,
        )
    }

    pub(crate) fn with_associations(
        enabled: Enabled,
        associations: AssociationMap<A, TokioClock>,
        link_config: LinkConfig,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message<A>>,
    ) -> Self {
        Self::with_transport(enabled, associations, link_config, config, messages)
    }

    pub(crate) fn seed_link(&mut self, seed_data: &[u8]) -> Result<(), LinkError> {
        self.driver.reader.seed_link(seed_data)
    }
}

#[cfg(test)]
impl<A: MasterApplication> MasterTask<A, crate::transport::mock::MockTransport> {
    pub(crate) fn set_rx_frame_info(&mut self, info: crate::link::header::FrameInfo) {
        self.driver.reader.set_rx_frame_info(info);
    }

    pub(crate) fn rx_frame_info(&self) -> crate::transport::mock::reader::RxFrameInfo {
        self.driver.reader.rx_frame_info()
    }
}

impl<A: MasterApplication, T: Transport> MasterTask<A, T> {
    pub(crate) fn with_transport(
        enabled: Enabled,
        associations: AssociationMap<A, TokioClock>,
        link_config: LinkConfig,
        config: MasterChannelConfig,
        messages: RequestReceiver<Message<A>>,
    ) -> Self {
        let clock = *associations.clock();
        let (mut reader, writer) = crate::transport::create_transport_layer(
            link_config,
            crate::link::LinkRole::Master,
            config.master.master_address,
            config.master.rx_buffer_size.value(),
        );
        reader.set_parse_options(config.master.parse_options());
        Self {
            core: MasterCore::new(config.master.tx_buffer_size, associations),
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
struct Driver<A: MasterApplication, T: Transport> {
    clock: TokioClock,
    reader: TransportReader<T>,
    writer: TransportWriter<T>,
    control: TaskControl<A>,
}

impl<A: MasterApplication, T: Transport> Driver<A, T> {
    /// Schedule work and run it, resetting the associations if it fails
    async fn step(
        &mut self,
        io: &mut PhysLayer,
        core: &mut MasterCore<A, TokioClock>,
    ) -> Result<(), RunError> {
        // a write or a wait sees a shutdown, but a task can fail without either (a poll that
        // can't be formatted), and one that is due again each time would never reach them
        self.check_shutdown()?;
        if let Err(err) = self.run_work(io, core).await {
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

    /// Run the next task until it ends, or idle once, failing the task if the session ends with it
    async fn run_work(
        &mut self,
        io: &mut PhysLayer,
        core: &mut MasterCore<A, TokioClock>,
    ) -> Result<(), RunError> {
        let (mut running, span) = core.schedule();
        async {
            let result = self.drive(io, &mut running).await;
            if let Err(err) = result {
                running.fail(err.into());
            }
            result
        }
        .instrument(span)
        .await
    }

    async fn drive(
        &mut self,
        io: &mut PhysLayer,
        running: &mut Running<'_, A, TokioClock>,
    ) -> Result<(), RunError> {
        loop {
            match running.poll() {
                Output::Transmit(tx) => self.transmit(io, tx).await?,
                Output::Wait(deadline) => self.wait(io, deadline, running).await?,
                Output::Schedule => return Ok(()),
            }
        }
    }

    async fn transmit(
        &mut self,
        io: &mut PhysLayer,
        tx: Transmit<'_, A, TokioClock>,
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
        running: &mut Running<'_, A, TokioClock>,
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
struct TaskControl<A: MasterApplication> {
    messages: RequestReceiver<Message<A>>,
    enabled: Enabled,
    decode_level: DecodeLevel,
}

impl<A: MasterApplication> TaskControl<A> {
    /// Receive and process the next handle message. While connected, a master message that leaves
    /// communication disabled stops the session
    async fn next_message<C: MonotonicClock>(
        &mut self,
        associations: &mut AssociationMap<A, C>,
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
                let now = Now::read(associations.clock());
                if let Ok(association) = associations.get_mut(msg.address) {
                    association.process_message(now, msg.details, is_connected);
                } else {
                    msg.on_association_failure();
                }
            }
        }
        Ok(())
    }

    fn process_master_message<C: MonotonicClock>(
        &mut self,
        msg: MasterMsg<A>,
        associations: &mut AssociationMap<A, C>,
    ) {
        match msg {
            MasterMsg::EnableCommunication(enabled) => {
                match enabled {
                    Enabled::Yes => tracing::info!("communication enabled"),
                    Enabled::No => tracing::info!("communication disabled"),
                }
                self.enabled = enabled;
            }
            MasterMsg::AddAssociation(address, config, app, promise) => {
                promise.complete(
                    associations
                        .register(address, config, *app)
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
