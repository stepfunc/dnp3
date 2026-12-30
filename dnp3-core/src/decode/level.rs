// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// How much of what a master or outstation sends and receives is logged, at each layer
///
/// Decoding for logging is off by default.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct DecodeLevel {
    /// Controls application layer decoding
    pub application: AppDecodeLevel,
    /// Controls transport layer decoding
    pub transport: TransportDecodeLevel,
    /// Controls link layer decoding
    pub link: LinkDecodeLevel,
}

/// Controls how transmitted and received application-layer fragments are decoded at the INFO log level
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum AppDecodeLevel {
    /// Decode nothing
    #[default]
    Nothing,
    /// Decode the header-only
    Header,
    /// Decode the header and the object headers
    ObjectHeaders,
    /// Decode the header, the object headers, and the object values
    ObjectValues,
}

/// Controls how transmitted and received transport segments are decoded at the INFO log level
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum TransportDecodeLevel {
    /// Decode nothing
    #[default]
    Nothing,
    /// Decode the header
    Header,
    /// Decode the header and the raw payload as hexadecimal
    Payload,
}

/// Controls how transmitted and received link frames are decoded at the INFO log level
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum LinkDecodeLevel {
    /// Decode nothing
    #[default]
    Nothing,
    /// Decode the header
    Header,
    /// Decode the header and the raw payload as hexadecimal
    Payload,
}

impl AppDecodeLevel {
    pub(crate) fn enabled(&self) -> bool {
        *self != Self::Nothing
    }

    pub(crate) fn object_headers(&self) -> bool {
        matches!(self, Self::ObjectHeaders | Self::ObjectValues)
    }

    pub(crate) fn object_values(&self) -> bool {
        *self == Self::ObjectValues
    }
}

impl TransportDecodeLevel {
    pub(crate) fn enabled(&self) -> bool {
        *self != Self::Nothing
    }

    pub(crate) fn payload_enabled(&self) -> bool {
        *self == Self::Payload
    }
}

impl LinkDecodeLevel {
    pub(crate) fn enabled(&self) -> bool {
        *self != Self::Nothing
    }

    pub(crate) fn payload_enabled(&self) -> bool {
        *self == Self::Payload
    }
}
