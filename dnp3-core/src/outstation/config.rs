// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::options::ParseOptions;
use crate::app::{BufferSize, Period, Timeout};
use core::net::SocketAddr;

use crate::driver::PhysAddr;
use crate::link::{EndpointAddress, LinkErrorMode, LinkReadMode};
use crate::transport::reader::ReceiveConfig;

/// The settings of a channel, which its outstations share
///
/// Built with [`ChannelConfig::default`] and consuming setters.
#[derive(Copy, Clone, Debug)]
pub struct ChannelConfig {
    pub(crate) rx_buffer_size: BufferSize,
    pub(crate) keep_alive: Option<Period>,
}

impl Default for ChannelConfig {
    fn default() -> Self {
        Self {
            rx_buffer_size: BufferSize::default(),
            keep_alive: Some(Period::saturating(core::time::Duration::from_secs(60))),
        }
    }
}

impl ChannelConfig {
    /// Size of the buffer for received requests, i.e. the transport reassembly buffer
    /// (default: [`BufferSize::default`])
    #[must_use]
    pub fn rx_buffer_size(self, value: BufferSize) -> Self {
        Self {
            rx_buffer_size: value,
            ..self
        }
    }

    /// Period without any message from the master before the channel sends REQUEST_LINK_STATUS;
    /// `None` disables keep-alives (default: 60 seconds)
    ///
    /// The first outstation added to the channel sends it, from its address, once that outstation
    /// has no response or confirm wait in progress, ahead of its next unsolicited response.
    #[must_use]
    pub fn keep_alive(self, value: Option<Period>) -> Self {
        Self {
            keep_alive: value,
            ..self
        }
    }
}

/// Outstation configuration parameters
///
/// Built with [`OutstationConfig::new`] and consuming setters for everything that has a default.
#[derive(Copy, Clone, Debug)]
pub struct OutstationConfig {
    pub(crate) outstation_address: EndpointAddress,
    pub(crate) master_address: EndpointAddress,
    pub(crate) solicited_buffer_size: BufferSize,
    pub(crate) unsolicited_buffer_size: BufferSize,
    pub(crate) confirm_timeout: Timeout,
    pub(crate) select_timeout: Timeout,
    pub(crate) self_address: bool,
    pub(crate) broadcast: bool,
    pub(crate) unsolicited: bool,
    pub(crate) respond_to_any_master: bool,
    pub(crate) max_unsolicited_retries: Option<usize>,
    pub(crate) unsolicited_retry_delay: Period,
    pub(crate) max_controls_per_request: Option<u16>,
    pub(crate) parse_zero_length_strings: bool,
}

impl OutstationConfig {
    /// Default unsolicited retry delay between series
    const DEFAULT_UNSOLICITED_RETRY_DELAY: Period =
        Period::saturating(core::time::Duration::from_secs(5));

    /// How requests are parsed
    pub(crate) fn parse_options(&self) -> ParseOptions {
        ParseOptions {
            parse_zero_length_strings: self.parse_zero_length_strings,
        }
    }

    /// constructs an `OutstationConfig` with default settings, except for the
    /// master and outstation link addresses which really don't have good defaults
    pub fn new(outstation_address: EndpointAddress, master_address: EndpointAddress) -> Self {
        Self {
            outstation_address,
            master_address,
            solicited_buffer_size: BufferSize::default(),
            unsolicited_buffer_size: BufferSize::default(),
            confirm_timeout: Timeout::default(),
            select_timeout: Timeout::default(),
            self_address: false,
            broadcast: false,
            unsolicited: false,
            respond_to_any_master: false,
            max_unsolicited_retries: None,
            unsolicited_retry_delay: Self::DEFAULT_UNSOLICITED_RETRY_DELAY,
            max_controls_per_request: None,
            parse_zero_length_strings: false,
        }
    }

    /// Size of the buffer for transmitted solicited responses (default: [`BufferSize::default`])
    #[must_use]
    pub fn solicited_buffer_size(self, value: BufferSize) -> Self {
        Self {
            solicited_buffer_size: value,
            ..self
        }
    }

    /// Size of the buffer for transmitted unsolicited responses (default: [`BufferSize::default`])
    #[must_use]
    pub fn unsolicited_buffer_size(self, value: BufferSize) -> Self {
        Self {
            unsolicited_buffer_size: value,
            ..self
        }
    }

    /// Confirm timeout for solicited and unsolicited responses (default: [`Timeout::default`])
    #[must_use]
    pub fn confirm_timeout(self, value: Timeout) -> Self {
        Self {
            confirm_timeout: value,
            ..self
        }
    }

    /// Timeout after which a matching OPERATE fails with
    /// [`CommandStatus::Timeout`](crate::app::control::CommandStatus::Timeout)
    /// (default: [`Timeout::default`])
    #[must_use]
    pub fn select_timeout(self, value: Timeout) -> Self {
        Self {
            select_timeout: value,
            ..self
        }
    }

    /// Respond to requests sent to the self address (default: `false`)
    ///
    /// On a channel of several outstations, only the first one added that enables it answers the
    /// self address, from its own address; enabling it on the others has no effect.
    #[must_use]
    pub fn self_address(self, value: bool) -> Self {
        Self {
            self_address: value,
            ..self
        }
    }

    /// Process valid broadcast requests (default: `false`)
    #[must_use]
    pub fn broadcast(self, value: bool) -> Self {
        Self {
            broadcast: value,
            ..self
        }
    }

    /// Process ENABLE/DISABLE UNSOLICITED requests and produce unsolicited responses
    /// (default: `false`)
    ///
    /// When disabled, the outstation answers ENABLE/DISABLE UNSOLICITED requests with IIN2.0
    /// (NO_FUNC_CODE_SUPPORT).
    #[must_use]
    pub fn unsolicited(self, value: bool) -> Self {
        Self {
            unsolicited: value,
            ..self
        }
    }

    /// Process every request as if it came from the configured master address (default: `false`)
    ///
    /// This can make the configuration of some systems easier, but shouldn't be used when
    /// unsolicited reporting is also required.
    #[must_use]
    pub fn respond_to_any_master(self, value: bool) -> Self {
        Self {
            respond_to_any_master: value,
            ..self
        }
    }

    /// Number of non-regenerated unsolicited retries to perform; `None` retries without limit
    /// (default: `None`)
    #[must_use]
    pub fn max_unsolicited_retries(self, value: Option<usize>) -> Self {
        Self {
            max_unsolicited_retries: value,
            ..self
        }
    }

    /// Time to wait after a failed unsolicited response series before starting another series
    /// (default: 5 seconds)
    #[must_use]
    pub fn unsolicited_retry_delay(self, value: Period) -> Self {
        Self {
            unsolicited_retry_delay: value,
            ..self
        }
    }

    /// Maximum number of controls in a single request; `None` means no limit (default: `None`)
    #[must_use]
    pub fn max_controls_per_request(self, value: Option<u16>) -> Self {
        Self {
            max_controls_per_request: value,
            ..self
        }
    }

    /// Parse zero-length octet strings, such as g110v0, instead of rejecting them (default: false)
    ///
    /// Off by default because accepting them makes resource exhaustion easier.
    #[must_use]
    pub fn parse_zero_length_strings(self, value: bool) -> Self {
        Self {
            parse_zero_length_strings: value,
            ..self
        }
    }
}

/// How an outstation reaches its master: what it reads, and where unsolicited responses and link
/// status requests go
#[derive(Copy, Clone, Debug)]
pub struct OutstationTransport(Transport);

/// What an [`OutstationTransport`] reads and sends to, so no other combination can be built
#[derive(Copy, Clone, Debug)]
enum Transport {
    Stream(LinkErrorMode),
    /// `remote` is where a bound socket sends what the outstation starts, or `None` on a socket
    /// connected to the master
    Udp {
        read_mode: LinkReadMode,
        remote: Option<SocketAddr>,
    },
}

impl OutstationTransport {
    /// A stream, such as TCP, TLS or a serial port, whose link layer treats a malformed frame as
    /// `error_mode` says
    pub const fn stream(error_mode: LinkErrorMode) -> Self {
        Self(Transport::Stream(error_mode))
    }

    /// A UDP socket connected to the master, which reads only its datagrams and writes only to it,
    /// reading frames that span datagrams as `read_mode` says
    pub const fn connected_udp(read_mode: LinkReadMode) -> Self {
        Self(Transport::Udp {
            read_mode,
            remote: None,
        })
    }

    /// A bound UDP socket, which reads datagrams from any sender and answers each request where it
    /// came from, sending unsolicited responses and link status requests to `remote`, and reading
    /// frames that span datagrams as `read_mode` says
    pub const fn bound_udp(read_mode: LinkReadMode, remote: SocketAddr) -> Self {
        Self(Transport::Udp {
            read_mode,
            remote: Some(remote),
        })
    }

    /// What the outstation reads, and where it sends what it starts
    pub(crate) fn into_parts(self) -> (ReceiveConfig, PhysAddr) {
        match self.0 {
            Transport::Stream(error_mode) => (ReceiveConfig::stream(error_mode), PhysAddr::NONE),
            Transport::Udp { read_mode, remote } => (
                ReceiveConfig::udp(read_mode),
                remote.map_or(PhysAddr::NONE, PhysAddr::from),
            ),
        }
    }
}
