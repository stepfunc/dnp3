// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::parser::Response;
use crate::app::{HeaderParseError, ResponseValidationError};
use crate::driver::PhysAddr;
use crate::link::header::Destination;
use crate::link::EndpointAddress;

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

#[derive(Debug, Copy, Clone)]
pub(crate) struct FragmentInfo {
    /// where it came from
    pub(crate) addr: FragmentAddr,
    /// where it was sent
    pub(crate) destination: Destination,
}

impl FragmentInfo {
    pub(crate) fn new(addr: FragmentAddr, destination: Destination) -> Self {
        FragmentInfo { addr, destination }
    }
}

#[derive(Copy, Clone)]
pub(crate) struct Fragment<'a> {
    pub(crate) info: FragmentInfo,
    pub(crate) data: &'a [u8],
}

pub(crate) enum TransportData<'a> {
    Fragment(Fragment<'a>),
    LinkLayerMessage(LinkLayerMessage),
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

pub(crate) enum TransportResponse<'a> {
    Response(FragmentAddr, Response<'a>),
    LinkLayerMessage(LinkLayerMessage),
    Error(FragmentAddr, TransportResponseError),
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum TransportResponseError {
    HeaderParseError(HeaderParseError),
    ResponseValidationError(ResponseValidationError),
}

impl From<HeaderParseError> for TransportResponseError {
    fn from(from: HeaderParseError) -> Self {
        Self::HeaderParseError(from)
    }
}

impl From<ResponseValidationError> for TransportResponseError {
    fn from(from: ResponseValidationError) -> Self {
        Self::ResponseValidationError(from)
    }
}
