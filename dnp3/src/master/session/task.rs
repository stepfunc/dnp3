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
use crate::master::messages::{MasterMsg, Message};
use crate::master::MasterChannelConfig;
use crate::phys::PhysLayer;
use crate::transport::{RealTransport, Transport, TransportReader, TransportWriter};
use crate::util::channel::Receiver;
use crate::util::clock::{MonotonicTime, TokioClock};
use crate::util::lifecycle::{Enabled, RunError, StopReason};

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
        messages: Receiver<Message>,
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
        messages: Receiver<Message>,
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
        messages: Receiver<Message>,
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

    /// Run the master until an error or shutdown occurs, then reset the associations, drain the
    /// handles' messages on shutdown, and reset the transport.
    ///
    /// Dropping this future drops the active task without notifying its association, so its
    /// requester sees what a dropped promise or file reader reports, and resets the transport as
    /// returning from it does.
    pub(crate) async fn run(&mut self, io: &mut PhysLayer) -> RunError {
        let mut driver = std::mem::DropGuard::new(&mut self.driver, Driver::reset);
        loop {
            let work = self.core.schedule();
            let span = work.span();
            if let Err(err) = driver
                .run_work(io, &mut self.core, work)
                .instrument(span)
                .await
            {
                self.core.reset(err);
                if RunError::Stop(StopReason::Shutdown) == err {
                    driver.control.messages.close_and_drain();
                }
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
            running.fail(err);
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
        self.writer
            .write_outbound(io, self.control.decode_level, tx.outbound())
            .await?;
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
    messages: Receiver<Message>,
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
