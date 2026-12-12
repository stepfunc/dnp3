// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::net::SocketAddr;

use crate::app::RetryStrategy;
use crate::link::LinkReadMode;
use crate::udp::factory::UdpFactory;
use crate::udp::UdpSocketMode;
use dnp3_core::outstation::OutstationTransport;

/// The UDP socket of an outstation
#[derive(Copy, Clone, Debug)]
pub struct OutstationUdpConfig {
    pub(crate) local: SocketAddr,
    pub(crate) remote: SocketAddr,
    pub(crate) socket_mode: UdpSocketMode,
    pub(crate) read_mode: LinkReadMode,
    pub(crate) retry: RetryStrategy,
}

impl OutstationUdpConfig {
    /// A socket bound to `local`, for the master at `remote`
    ///
    /// With [`UdpSocketMode::OneToOne`], the default, the outstation reads from and answers only
    /// `remote`, matching its address and port. With [`UdpSocketMode::OneToMany`], it answers each
    /// request at its source address and port, and sends unsolicited responses and link status
    /// requests to `remote`.
    pub fn new(local: SocketAddr, remote: SocketAddr) -> Self {
        Self {
            local,
            remote,
            socket_mode: UdpSocketMode::OneToOne,
            read_mode: LinkReadMode::Datagram,
            retry: RetryStrategy::default(),
        }
    }

    /// Which remote endpoints the socket exchanges datagrams with (default:
    /// [`UdpSocketMode::OneToOne`])
    #[must_use]
    pub fn socket_mode(self, value: UdpSocketMode) -> Self {
        Self {
            socket_mode: value,
            ..self
        }
    }

    /// How link frames are read from datagrams (default: [`LinkReadMode::Datagram`])
    #[must_use]
    pub fn read_mode(self, value: LinkReadMode) -> Self {
        Self {
            read_mode: value,
            ..self
        }
    }

    /// Delays before opening the socket again after binding or connecting it fails, or after its
    /// session fails (default: [`RetryStrategy::default`])
    #[must_use]
    pub fn retry(self, value: RetryStrategy) -> Self {
        Self {
            retry: value,
            ..self
        }
    }

    pub(crate) fn factory(&self) -> UdpFactory {
        match self.socket_mode {
            UdpSocketMode::OneToOne => UdpFactory::connected(self.local, self.remote),
            UdpSocketMode::OneToMany => UdpFactory::bound(self.local),
        }
    }

    /// How the outstation reaches its master on its socket
    pub(crate) fn transport(&self) -> OutstationTransport {
        match self.socket_mode {
            UdpSocketMode::OneToOne => OutstationTransport::connected_udp(self.read_mode),
            UdpSocketMode::OneToMany => OutstationTransport::bound_udp(self.read_mode, self.remote),
        }
    }
}
