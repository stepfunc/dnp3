// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{Listener, NullListener, RetryStrategy};
use crate::link::reader::LinkModes;
use crate::outstation::session::task::OutstationTask as ProtocolOutstationTask;
use crate::outstation::{
    ControlHandler, OutstationApplication, OutstationConfig, OutstationHandle,
    OutstationInformation,
};
use crate::phys::{PhysAddr, PhysLayer};
use crate::serial::task::SerialTask;
use crate::serial::{PortState, SerialSettings};
use crate::session::Session;
use crate::util::lifecycle::Enabled;
use tracing::Instrument;

/// A fully configured serial outstation that has not yet opened its serial port.
#[cfg(feature = "unstable")]
pub struct SerialOutstation {
    task: ProtocolOutstationTask,
}

#[cfg(feature = "unstable")]
impl std::fmt::Debug for SerialOutstation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SerialOutstation").finish_non_exhaustive()
    }
}

pub(crate) struct OneShotSerialOutstationTask {
    serial: tokio_serial::SerialStream,
    task: ProtocolOutstationTask,
}

#[cfg(feature = "unstable")]
impl SerialOutstation {
    /// Create a fully configured serial outstation without opening a serial port.
    pub fn new(
        config: OutstationConfig,
        application: Box<dyn OutstationApplication>,
        information: Box<dyn OutstationInformation>,
        control_handler: Box<dyn ControlHandler>,
    ) -> (Self, OutstationHandle) {
        let (task, handle) = create_outstation(config, application, information, control_handler);
        (Self { task }, handle)
    }

    /// Open and configure the serial port, producing a task that is ready to run.
    pub fn open(
        self,
        path: &str,
        settings: SerialSettings,
    ) -> std::io::Result<crate::outstation::OutstationTask> {
        let serial = crate::serial::open(path, settings)?;
        Ok(crate::outstation::OutstationTask::serial(
            OneShotSerialOutstationTask::new(serial, self.task),
        ))
    }
}

impl OneShotSerialOutstationTask {
    fn new(serial: tokio_serial::SerialStream, task: ProtocolOutstationTask) -> Self {
        Self { serial, task }
    }

    pub(crate) async fn run(mut self) {
        let mut io = PhysLayer::serial(self.serial);
        let _: crate::util::lifecycle::RunError = self.task.run(&mut io).await;
        self.task.finish().await;
    }
}

fn create_outstation(
    config: OutstationConfig,
    application: Box<dyn OutstationApplication>,
    information: Box<dyn OutstationInformation>,
    control_handler: Box<dyn ControlHandler>,
) -> (ProtocolOutstationTask, OutstationHandle) {
    ProtocolOutstationTask::create(
        Enabled::Yes,
        LinkModes::serial(),
        config,
        PhysAddr::None,
        application,
        information,
        control_handler,
    )
}

/// Spawn an outstation task onto the `Tokio` runtime. The task runs until it is shut down with
/// [`OutstationHandle::shutdown`](crate::outstation::OutstationHandle::shutdown), every clone of the
/// returned handle is dropped, or
/// a serial port error occurs, e.g. a serial port is removed from the OS. It attempts to open
/// the serial port immediately, and fails if it cannot.
///
/// Most users should prefer [`spawn_outstation_serial_2`]. This function remains for API
/// compatibility reasons, but will likely be removed in future MAJOR release of the library.
///
/// **Note**: This function may only be called from within the runtime itself, and panics otherwise.
/// Use Runtime::enter() if required.
pub fn spawn_outstation_serial(
    path: &str,
    settings: SerialSettings,
    config: OutstationConfig,
    application: Box<dyn OutstationApplication>,
    information: Box<dyn OutstationInformation>,
    control_handler: Box<dyn ControlHandler>,
) -> std::io::Result<OutstationHandle> {
    let serial = crate::serial::open(path, settings)?;
    let (task, handle) = create_outstation(config, application, information, control_handler);
    let log_path = path.to_owned();
    tokio::spawn(
        OneShotSerialOutstationTask::new(serial, task)
            .run()
            .instrument(tracing::info_span!("dnp3-outstation-serial", "port" = ?log_path)),
    );
    Ok(handle)
}

/// Spawns an outstation task onto the `Tokio` runtime. The task runs until it is shut down with
/// [`OutstationHandle::shutdown`](crate::outstation::OutstationHandle::shutdown) or every clone of the
/// returned handle is dropped.
/// It is tolerant to the serial port being unavailable at startup or being removed from the OS. It
/// uses the provided `RetryStrategy` to determine when to retry the port if the port cannot be
/// opened or fails.
///
/// This function should be preferred over [`spawn_outstation_serial`] and will become the only method
/// available in a future 2.0 release.
///
/// **Note**: This function may only be called from within the runtime itself, and panics otherwise.
/// Use Runtime::enter() if required.
#[expect(
    clippy::too_many_arguments,
    reason = "the public spawn function takes each part of its configuration separately"
)]
pub fn spawn_outstation_serial_2(
    path: &str,
    settings: SerialSettings,
    config: OutstationConfig,
    retry: RetryStrategy,
    application: Box<dyn OutstationApplication>,
    information: Box<dyn OutstationInformation>,
    control_handler: Box<dyn ControlHandler>,
    listener: Box<dyn Listener<PortState>>,
) -> OutstationHandle {
    let (task, handle) = create_outstation(config, application, information, control_handler);

    let port = crate::serial::SerialPort::new(path, settings)
        .retry(retry)
        .listener(listener);
    let serial = SerialTask::new(port, None, Session::outstation(task));

    let log_path = path.to_owned();
    let future = async move {
        serial
            .run()
            .instrument(tracing::info_span!("dnp3-outstation-serial", "port" = ?log_path))
            .await;
    };
    tokio::spawn(future);
    handle
}

/// This function was added post 1.0 to provide fault tolerance for outstation serial ports.
///
/// This function is implemented by calling [`spawn_outstation_serial_2`] with a post listener that does nothing.
pub fn spawn_outstation_serial_fault_tolerant(
    path: &str,
    settings: SerialSettings,
    config: OutstationConfig,
    retry: RetryStrategy,
    application: Box<dyn OutstationApplication>,
    information: Box<dyn OutstationInformation>,
    control_handler: Box<dyn ControlHandler>,
) -> OutstationHandle {
    spawn_outstation_serial_2(
        path,
        settings,
        config,
        retry,
        application,
        information,
        control_handler,
        NullListener::create(),
    )
}

#[cfg(test)]
#[cfg(feature = "unstable")]
mod tests {
    use super::*;
    use crate::util::test_support::{outstation_config, NullApplication, NullInformation};

    fn create() -> (SerialOutstation, OutstationHandle) {
        SerialOutstation::new(
            outstation_config(10, 1),
            Box::new(NullApplication),
            Box::new(NullInformation),
            crate::outstation::DefaultControlHandler::create(),
        )
    }

    #[test]
    fn construction_does_not_require_a_runtime() {
        let (_outstation, _handle) = create();
    }

    #[test]
    fn failed_open_does_not_produce_a_task() {
        let (outstation, _handle) = create();
        let result = outstation.open(
            "/path/that/does/not/exist/dnp3-test",
            SerialSettings::default(),
        );
        result.unwrap_err();
    }
}
