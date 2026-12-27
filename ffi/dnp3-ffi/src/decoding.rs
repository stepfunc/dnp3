// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use dnp3::decode::*;

impl From<crate::ffi::DecodeLevel> for DecodeLevel {
    fn from(from: crate::ffi::DecodeLevel) -> Self {
        Self {
            application: from.application().into(),
            transport: from.transport().into(),
            link: from.link().into(),
            physical: from.physical().into(),
        }
    }
}

impl From<crate::ffi::AppDecodeLevel> for AppDecodeLevel {
    fn from(from: crate::ffi::AppDecodeLevel) -> Self {
        match from {
            crate::ffi::AppDecodeLevel::Nothing => Self::Nothing,
            crate::ffi::AppDecodeLevel::Header => Self::Header,
            crate::ffi::AppDecodeLevel::ObjectHeaders => Self::ObjectHeaders,
            crate::ffi::AppDecodeLevel::ObjectValues => Self::ObjectValues,
        }
    }
}

impl From<crate::ffi::TransportDecodeLevel> for TransportDecodeLevel {
    fn from(from: crate::ffi::TransportDecodeLevel) -> Self {
        match from {
            crate::ffi::TransportDecodeLevel::Nothing => Self::Nothing,
            crate::ffi::TransportDecodeLevel::Header => Self::Header,
            crate::ffi::TransportDecodeLevel::Payload => Self::Payload,
        }
    }
}

impl From<crate::ffi::LinkDecodeLevel> for LinkDecodeLevel {
    fn from(from: crate::ffi::LinkDecodeLevel) -> Self {
        match from {
            crate::ffi::LinkDecodeLevel::Nothing => Self::Nothing,
            crate::ffi::LinkDecodeLevel::Header => Self::Header,
            crate::ffi::LinkDecodeLevel::Payload => Self::Payload,
        }
    }
}

impl From<crate::ffi::PhysDecodeLevel> for PhysDecodeLevel {
    fn from(from: crate::ffi::PhysDecodeLevel) -> Self {
        match from {
            crate::ffi::PhysDecodeLevel::Nothing => Self::Nothing,
            crate::ffi::PhysDecodeLevel::Length => Self::Length,
            crate::ffi::PhysDecodeLevel::Data => Self::Data,
        }
    }
}
