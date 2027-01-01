// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::driver::PhysAddr;
use crate::link::EndpointAddress;
use crate::link::header::FrameInfo;

/// What a sans-I/O core wants its I/O loop to transmit
#[derive(Copy, Clone, Debug)]
pub(crate) enum Outbound<'a> {
    /// An application-layer fragment to segment and write to `destination`
    Fragment {
        destination: FragmentAddr,
        bytes: &'a [u8],
    },
    /// A link-layer `REQUEST_LINK_STATUS` frame to write to `destination`
    LinkStatusRequest { destination: FragmentAddr },
}

impl Outbound<'_> {
    /// Where it goes
    pub(crate) fn destination(self) -> FragmentAddr {
        match self {
            Self::Fragment { destination, .. } | Self::LinkStatusRequest { destination } => {
                destination
            }
        }
    }
}

#[derive(Debug, Copy, Clone)]
pub(crate) struct FragmentAddr {
    /// remote link address
    pub(crate) link: EndpointAddress,
    /// remote physical-layer address
    pub(crate) phys: PhysAddr,
}

#[derive(Copy, Clone)]
pub(crate) struct Fragment<'a> {
    /// what the link layer said of the last frame it came in
    pub(crate) info: FrameInfo,
    pub(crate) data: &'a [u8],
}

impl Fragment<'_> {
    /// Where it came from
    pub(crate) fn source(&self) -> FragmentAddr {
        FragmentAddr {
            link: self.info.source,
            phys: self.info.phys_addr,
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq)]
pub(crate) struct LinkLayerMessage {
    pub(crate) source: EndpointAddress,
    pub(crate) message: LinkLayerMessageType,
}

#[derive(Debug, Copy, Clone, PartialEq)]
pub(crate) enum LinkLayerMessageType {
    LinkStatusRequest,
    LinkStatusResponse,
}
