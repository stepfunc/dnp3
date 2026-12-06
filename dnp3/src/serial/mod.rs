// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use tokio_serial::SerialStream;

use crate::link::LinkErrorMode;
use dnp3_core::master::MasterTransport;

/// Number of data bits per character
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum DataBits {
    /// 5 bits per character
    Five,
    /// 6 bits per character
    Six,
    /// 7 bits per character
    Seven,
    #[default]
    /// 8 bits per character
    Eight,
}

impl From<DataBits> for tokio_serial::DataBits {
    fn from(value: DataBits) -> Self {
        match value {
            DataBits::Five => Self::Five,
            DataBits::Six => Self::Six,
            DataBits::Seven => Self::Seven,
            DataBits::Eight => Self::Eight,
        }
    }
}

/// Flow control
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum FlowControl {
    #[default]
    /// No flow control
    None,
    /// Software flow control (XON/XOFF)
    Software,
    /// Hardware flow control (RTS/CTS)
    Hardware,
}

impl From<FlowControl> for tokio_serial::FlowControl {
    fn from(value: FlowControl) -> Self {
        match value {
            FlowControl::None => Self::None,
            FlowControl::Software => Self::Software,
            FlowControl::Hardware => Self::Hardware,
        }
    }
}

/// Parity checking
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Parity {
    #[default]
    /// No parity bit
    None,
    /// Odd parity
    Odd,
    /// Even parity
    Even,
}

impl From<Parity> for tokio_serial::Parity {
    fn from(value: Parity) -> Self {
        match value {
            Parity::None => Self::None,
            Parity::Odd => Self::Odd,
            Parity::Even => Self::Even,
        }
    }
}

/// Number of stop bits
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum StopBits {
    #[default]
    /// One stop bit
    One,
    /// Two stop bits
    Two,
}

impl From<StopBits> for tokio_serial::StopBits {
    fn from(value: StopBits) -> Self {
        match value {
            StopBits::One => Self::One,
            StopBits::Two => Self::Two,
        }
    }
}

/// Serial port settings
///
/// [`SerialSettings::default`] is 9600 baud, 8 data bits, no parity, one stop bit and no flow
/// control; the setters change single settings.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SerialSettings {
    pub(crate) baud_rate: u32,
    pub(crate) data_bits: DataBits,
    pub(crate) flow_control: FlowControl,
    pub(crate) stop_bits: StopBits,
    pub(crate) parity: Parity,
}

impl SerialSettings {
    /// Baud rate of the port (default: 9600)
    #[must_use]
    pub fn baud_rate(self, value: u32) -> Self {
        Self {
            baud_rate: value,
            ..self
        }
    }

    /// Number of data bits (default: [`DataBits::Eight`])
    #[must_use]
    pub fn data_bits(self, value: DataBits) -> Self {
        Self {
            data_bits: value,
            ..self
        }
    }

    /// Flow control (default: [`FlowControl::None`])
    #[must_use]
    pub fn flow_control(self, value: FlowControl) -> Self {
        Self {
            flow_control: value,
            ..self
        }
    }

    /// Number of stop bits (default: [`StopBits::One`])
    #[must_use]
    pub fn stop_bits(self, value: StopBits) -> Self {
        Self {
            stop_bits: value,
            ..self
        }
    }

    /// Parity (default: [`Parity::None`])
    #[must_use]
    pub fn parity(self, value: Parity) -> Self {
        Self {
            parity: value,
            ..self
        }
    }

    pub(crate) fn apply(
        &self,
        builder: tokio_serial::SerialPortBuilder,
    ) -> tokio_serial::SerialPortBuilder {
        builder
            .baud_rate(self.baud_rate)
            .data_bits(self.data_bits.into())
            .flow_control(self.flow_control.into())
            .stop_bits(self.stop_bits.into())
            .parity(self.parity.into())
    }
}

impl Default for SerialSettings {
    fn default() -> Self {
        Self {
            baud_rate: 9600,
            data_bits: DataBits::default(),
            flow_control: FlowControl::default(),
            stop_bits: StopBits::default(),
            parity: Parity::default(),
        }
    }
}

pub(crate) fn open(path: &str, settings: SerialSettings) -> tokio_serial::Result<SerialStream> {
    let builder = settings.apply(tokio_serial::new(path, settings.baud_rate));
    SerialStream::open(&builder)
}

pub use port::*;

mod port;
pub(crate) mod task;

#[cfg(test)]
mod lifecycle_tests;

/// State of the serial port
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PortState {
    /// Disabled and idle until enabled
    Disabled,
    /// waiting to perform an open retry
    Wait(std::time::Duration),
    /// Port is open
    Open,
    /// Task has been shut down
    Shutdown,
}

/// How a serial port's link layer treats a malformed frame: it discards it, since a serial line
/// carries noise
pub(crate) const LINK_ERROR_MODE: LinkErrorMode = LinkErrorMode::Discard;

/// How a serial port is received: as a stream whose link layer discards malformed frames
pub(crate) const fn receive_config() -> MasterTransport {
    MasterTransport::stream(LINK_ERROR_MODE)
}
