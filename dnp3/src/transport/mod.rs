// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub(crate) use reader::*;
pub(crate) use types::*;

use std::future::Future;

use crate::decode::DecodeLevel;
use crate::link::{EndpointAddress, LinkConfig, LinkRole};
use crate::phys::PhysLayer;
use crate::util::end::EndReason;

pub(crate) mod real;

pub(crate) use real::RealTransport;

mod reader;
mod types;

/// A transport layer's receive side, which reads fragments from a physical layer
pub(crate) trait Transport: Send + 'static {
    type Reader: TransportRead;

    fn new(
        link_config: LinkConfig,
        role: LinkRole,
        address: EndpointAddress,
        rx_buffer_size: usize,
    ) -> Self::Reader;
}

/// Reads fragments and link-layer messages
pub(crate) trait TransportRead: Send {
    /// Read until a fragment or link-layer message is available, returning at once if one already
    /// is. Callers race this against timers and drop it, so cancelling it must not lose data.
    fn read(
        &mut self,
        io: &mut PhysLayer,
        level: DecodeLevel,
    ) -> impl Future<Output = Result<(), EndReason>> + Send;

    /// Consume the available fragment or link-layer message
    fn pop(&mut self) -> Option<TransportData<'_>>;

    /// Discard everything received, between communication sessions
    fn reset(&mut self);
}

pub(crate) fn create_transport_layer<T: Transport>(
    link_config: LinkConfig,
    role: LinkRole,
    address: EndpointAddress,
    rx_buffer_size: usize,
) -> TransportReader<T> {
    TransportReader::new(T::new(link_config, role, address, rx_buffer_size))
}
