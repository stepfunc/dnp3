// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use dnp3_core::decode::DecodeLevel as CoreDecodeLevel;
#[doc(inline)]
pub use dnp3_core::decode::{AppDecodeLevel, LinkDecodeLevel, TransportDecodeLevel};

/// Controls the decoding of transmitted and received data at the application, transport, and link layer
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct DecodeLevel {
    /// Controls application layer decoding
    pub application: AppDecodeLevel,
    /// Controls transport layer decoding
    pub transport: TransportDecodeLevel,
    /// Controls link layer decoding
    pub link: LinkDecodeLevel,
    /// Controls the logging of physical layer read/write
    pub physical: PhysDecodeLevel,
}

/// Controls how data transmitted at the physical layer (TCP, serial, etc) is logged
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum PhysDecodeLevel {
    /// Log nothing
    #[default]
    Nothing,
    /// Log only the length of data that is sent and received
    Length,
    /// Log the length and the actual data that is sent and received
    Data,
}

impl DecodeLevel {
    /// construct a `DecodeLevel` with nothing enabled
    pub fn nothing() -> Self {
        Self::default()
    }

    /// construct a `DecodeLevel` from its fields
    pub fn new(
        application: AppDecodeLevel,
        transport: TransportDecodeLevel,
        link: LinkDecodeLevel,
        physical: PhysDecodeLevel,
    ) -> Self {
        DecodeLevel {
            application,
            transport,
            link,
            physical,
        }
    }

    /// The level of the layers in the core: all but the physical layer
    pub(crate) fn core(self) -> CoreDecodeLevel {
        CoreDecodeLevel {
            application: self.application,
            transport: self.transport,
            link: self.link,
        }
    }
}

impl DecodeLevel {
    /// The level whose physical layer is `physical`, and whose other layers are those of `core`
    pub(crate) fn from_parts(core: CoreDecodeLevel, physical: PhysDecodeLevel) -> Self {
        Self {
            application: core.application,
            transport: core.transport,
            link: core.link,
            physical,
        }
    }
}

impl From<AppDecodeLevel> for DecodeLevel {
    fn from(application: AppDecodeLevel) -> Self {
        Self {
            application,
            ..Self::default()
        }
    }
}

impl PhysDecodeLevel {
    pub(crate) fn enabled(&self) -> bool {
        match self {
            PhysDecodeLevel::Nothing => false,
            PhysDecodeLevel::Length => true,
            PhysDecodeLevel::Data => true,
        }
    }

    pub(crate) fn data_enabled(&self) -> bool {
        match self {
            PhysDecodeLevel::Nothing => false,
            PhysDecodeLevel::Length => false,
            PhysDecodeLevel::Data => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: DecodeLevel = DecodeLevel {
        application: AppDecodeLevel::Nothing,
        transport: TransportDecodeLevel::Nothing,
        link: LinkDecodeLevel::Nothing,
        physical: PhysDecodeLevel::Nothing,
    };

    #[test]
    fn default_and_an_application_level_leave_the_other_layers_off() {
        assert_eq!(DecodeLevel::default(), NOTHING);
        assert_eq!(DecodeLevel::nothing(), NOTHING);
        assert_eq!(
            DecodeLevel::from(AppDecodeLevel::ObjectValues),
            DecodeLevel {
                application: AppDecodeLevel::ObjectValues,
                ..NOTHING
            }
        );
    }

    #[test]
    fn every_physical_level_above_nothing_is_enabled() {
        let physical = [
            PhysDecodeLevel::Nothing,
            PhysDecodeLevel::Length,
            PhysDecodeLevel::Data,
        ];
        assert_eq!(physical.map(|x| x.enabled()), [false, true, true]);
    }
}
