// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::options::ParseOptions;
use crate::app::BufferSize;
use crate::link::EndpointAddress;

/// Protocol settings of a master: its address, buffer sizes and parsing options
#[derive(Copy, Clone, Debug)]
pub struct MasterConfig {
    pub(crate) master_address: EndpointAddress,
    pub(crate) tx_buffer_size: BufferSize,
    pub(crate) rx_buffer_size: BufferSize<2048>,
    pub(crate) parse_zero_length_strings: bool,
}

impl MasterConfig {
    /// Create a configuration for the master at `master_address`, with default buffer sizes and
    /// parsing options
    pub fn new(master_address: EndpointAddress) -> Self {
        Self {
            master_address,
            tx_buffer_size: BufferSize::default(),
            rx_buffer_size: BufferSize::default(),
            parse_zero_length_strings: false,
        }
    }

    /// Size of the buffer requests are written to (default: 2048)
    #[must_use]
    pub fn tx_buffer_size(self, value: BufferSize) -> Self {
        Self {
            tx_buffer_size: value,
            ..self
        }
    }

    /// Size of the buffer responses are assembled in (default: 2048)
    ///
    /// A master must accept fragments of 2048 bytes, so [`BufferSize::saturating`] raises a smaller
    /// size to 2048.
    #[must_use]
    pub fn rx_buffer_size(self, value: BufferSize<2048>) -> Self {
        Self {
            rx_buffer_size: value,
            ..self
        }
    }

    /// Parse empty octet strings encoded as g110v0 or g111v0 (default: false)
    ///
    /// Some legacy devices send empty strings this way, which the specification doesn't permit.
    /// Leave it off unless a device needs it.
    #[must_use]
    pub fn parse_zero_length_strings(self, value: bool) -> Self {
        Self {
            parse_zero_length_strings: value,
            ..self
        }
    }

    pub(crate) fn parse_options(&self) -> ParseOptions {
        ParseOptions {
            parse_zero_length_strings: self.parse_zero_length_strings,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // catches a setter that ignores its argument, or a master receive buffer that takes the
    // 249-byte minimum of the other buffers
    #[test]
    fn rx_buffer_size_below_2048_is_2048() {
        let config =
            MasterConfig::new(EndpointAddress::raw(1)).rx_buffer_size(BufferSize::saturating(4096));
        assert_eq!(config.rx_buffer_size.value(), 4096);

        let config = config.rx_buffer_size(BufferSize::saturating(2047));
        assert_eq!(config.rx_buffer_size.value(), 2048);
    }
}
