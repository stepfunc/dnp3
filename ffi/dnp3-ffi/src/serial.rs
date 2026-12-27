// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Serial ports

use dnp3::app::{Listener, RetryStrategy};
use dnp3::master::{MasterBuilder, MasterTask};
use dnp3::outstation::{OutstationApplication, OutstationBuilder, OutstationTask};
use dnp3::serial::*;

use crate::ffi::{self, ParamError};
use crate::handler::Application;

/// What a `serial_port_config` holds
#[derive(Clone)]
pub struct SerialPortSettings {
    path: String,
    settings: SerialSettings,
    retry: RetryStrategy,
}

impl SerialPortSettings {
    /// Fails only in a library built without serial support
    pub(crate) fn new(path: &str, settings: ffi::SerialSettings) -> Result<Self, ParamError> {
        Ok(Self {
            path: path.to_string(),
            settings: settings.into(),
            retry: RetryStrategy::default(),
        })
    }

    pub(crate) fn retry_strategy(self, value: ffi::RetryStrategy) -> Self {
        Self {
            retry: value.into(),
            ..self
        }
    }

    pub(crate) fn master(
        self,
        builder: MasterBuilder<Application>,
        listener: ffi::PortStateListener,
    ) -> MasterTask<Application> {
        builder.serial(self.port(listener))
    }

    pub(crate) fn outstation<A: OutstationApplication>(
        self,
        builder: OutstationBuilder<A>,
        listener: ffi::PortStateListener,
    ) -> OutstationTask<A> {
        builder.serial(self.port(listener))
    }

    fn port(self, listener: ffi::PortStateListener) -> SerialPort {
        SerialPort::new(self.path, self.settings)
            .retry(self.retry)
            .listener(listener)
    }
}

impl Listener<PortState> for ffi::PortStateListener {
    async fn update(&mut self, value: PortState) {
        self.on_change(value.into());
    }
}

impl From<PortState> for ffi::PortState {
    fn from(value: PortState) -> Self {
        match value {
            PortState::Disabled => Self::Disabled,
            PortState::Wait(_) => Self::Wait,
            PortState::Open => Self::Open,
            PortState::Shutdown => Self::Shutdown,
        }
    }
}

impl From<ffi::SerialSettings> for SerialSettings {
    fn from(from: ffi::SerialSettings) -> Self {
        Self::default()
            .baud_rate(from.baud_rate())
            .data_bits(match from.data_bits() {
                ffi::DataBits::Five => DataBits::Five,
                ffi::DataBits::Six => DataBits::Six,
                ffi::DataBits::Seven => DataBits::Seven,
                ffi::DataBits::Eight => DataBits::Eight,
            })
            .flow_control(match from.flow_control() {
                ffi::FlowControl::None => FlowControl::None,
                ffi::FlowControl::Software => FlowControl::Software,
                ffi::FlowControl::Hardware => FlowControl::Hardware,
            })
            .parity(match from.parity() {
                ffi::Parity::None => Parity::None,
                ffi::Parity::Odd => Parity::Odd,
                ffi::Parity::Even => Parity::Even,
            })
            .stop_bits(match from.stop_bits() {
                ffi::StopBits::One => StopBits::One,
                ffi::StopBits::Two => StopBits::Two,
            })
    }
}
