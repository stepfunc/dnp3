// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::options::ParseOptions;
use crate::app::{BufferSize, Period};
use core::net::SocketAddr;
use core::num::NonZeroU16;

use crate::driver::PhysAddr;
use crate::link::{EndpointAddress, LinkErrorMode, LinkReadMode};
use crate::transport::reader::ReceiveConfig;
use crate::util::clock::MonotonicTime;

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
            keep_alive: Some(Period::from_secs(60)),
        }
    }
}

impl ChannelConfig {
    /// Size of the buffer for received requests (default: [`BufferSize::default`])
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
    /// The first outstation added to the channel sends it, from its address.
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
    /// what a session reads while it runs
    pub(crate) session: SessionConfig,
    pub(crate) unsolicited_buffer_size: BufferSize,
    pub(crate) support_unsolicited: bool,
    pub(crate) respond_to_self_address: bool,
    pub(crate) parse_zero_length_strings: bool,
}

/// The settings an outstation session reads while it runs; the rest of [`OutstationConfig`] is
/// read only when the session is built
#[derive(Copy, Clone, Debug)]
pub(crate) struct SessionConfig {
    /// the station's own link address, which its frames come from
    pub(crate) outstation_address: EndpointAddress,
    /// the master a session accepts requests from when `begin_session` names none
    pub(crate) master_address: EndpointAddress,
    /// the size of a solicited response, which bounds the controls of a request by their echo
    pub(crate) solicited_buffer_size: BufferSize,
    pub(crate) confirm_timeout: Period,
    pub(crate) select_timeout: Period,
    pub(crate) process_broadcast: bool,
    pub(crate) respond_to_any_master: bool,
    pub(crate) max_unsolicited_retries: Option<usize>,
    pub(crate) unsolicited_retry_delay: Period,
    pub(crate) unsolicited_hold: Option<UnsolicitedHold>,
    pub(crate) max_controls_per_request: Option<u16>,
    pub(crate) max_non_read_headers: u16,
}

/// How long the outstation gathers events before it starts an unsolicited response series
///
/// The first event queued in a class the master enabled starts the hold, and later events don't
/// restart it. When the hold expires, or with a count once that many events are queued, the
/// outstation reports every event queued in the enabled classes. Retries and the null unsolicited
/// response at startup aren't held.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct UnsolicitedHold {
    hold: Period,
    count: Option<NonZeroU16>,
}

impl UnsolicitedHold {
    /// Gather events for `hold` after the first one before sending
    pub const fn new(hold: Period) -> Self {
        Self { hold, count: None }
    }

    /// Also send once `count` events are queued in the enabled classes, before the hold expires
    #[must_use]
    pub const fn or_count(self, count: NonZeroU16) -> Self {
        Self {
            hold: self.hold,
            count: Some(count),
        }
    }

    /// The time the hold of events first seen at `now` expires
    pub(crate) fn deadline(self, now: MonotonicTime) -> MonotonicTime {
        self.hold.deadline(now)
    }

    /// Whether `queued` events reach the count, if there is one
    pub(crate) fn is_count_reached(self, queued: usize) -> bool {
        self.count
            .is_some_and(|count| queued >= usize::from(count.get()))
    }
}

impl OutstationConfig {
    /// Default unsolicited retry delay between series
    const DEFAULT_UNSOLICITED_RETRY_DELAY: Period = Period::from_secs(5);

    /// Default confirm and select timeouts
    const DEFAULT_TIMEOUT: Period = Period::from_secs(5);

    /// How requests are parsed
    pub(crate) fn parse_options(&self) -> ParseOptions {
        ParseOptions {
            parse_zero_length_strings: self.parse_zero_length_strings,
        }
    }

    /// Default address of the master the outstation answers
    const DEFAULT_MASTER_ADDRESS: EndpointAddress = EndpointAddress::raw(1);

    /// Default maximum of object headers in a request other than a READ
    const DEFAULT_MAX_NON_READ_HEADERS: u16 = 128;

    /// An outstation at `outstation_address`, with defaults for everything else
    pub fn new(outstation_address: EndpointAddress) -> Self {
        Self {
            session: SessionConfig {
                outstation_address,
                master_address: Self::DEFAULT_MASTER_ADDRESS,
                solicited_buffer_size: BufferSize::default(),
                confirm_timeout: Self::DEFAULT_TIMEOUT,
                select_timeout: Self::DEFAULT_TIMEOUT,
                process_broadcast: false,
                respond_to_any_master: false,
                max_unsolicited_retries: None,
                unsolicited_retry_delay: Self::DEFAULT_UNSOLICITED_RETRY_DELAY,
                unsolicited_hold: None,
                max_controls_per_request: None,
                max_non_read_headers: Self::DEFAULT_MAX_NON_READ_HEADERS,
            },
            unsolicited_buffer_size: BufferSize::default(),
            support_unsolicited: false,
            respond_to_self_address: false,
            parse_zero_length_strings: false,
        }
    }

    /// Address of the master the outstation answers (default: 1)
    ///
    /// The outstation discards a request from any other master, unless
    /// [`respond_to_any_master`](Self::respond_to_any_master) is on. A session can use another
    /// master address: in the dnp3 crate, a TCP client's `ConnectionInfo::master_address`, and in
    /// this crate, [`Outstation::begin_session`](crate::outstation::Outstation::begin_session).
    #[must_use]
    pub fn master_address(mut self, value: EndpointAddress) -> Self {
        self.session.master_address = value;
        self
    }

    /// Size of the buffer for transmitted solicited responses (default: [`BufferSize::default`])
    ///
    /// An event that can't fit an empty response is dropped with a warning. Only an octet string
    /// event can be that large: one of 255 bytes needs a buffer of 266 bytes.
    #[must_use]
    pub fn solicited_buffer_size(mut self, value: BufferSize) -> Self {
        self.session.solicited_buffer_size = value;
        self
    }

    /// Size of the buffer for transmitted unsolicited responses (default: [`BufferSize::default`])
    ///
    /// An event that can't fit an empty unsolicited response is dropped, as
    /// [`solicited_buffer_size`](Self::solicited_buffer_size) describes.
    #[must_use]
    pub fn unsolicited_buffer_size(mut self, value: BufferSize) -> Self {
        self.unsolicited_buffer_size = value;
        self
    }

    /// Confirm timeout for solicited and unsolicited responses (default: 5 seconds)
    #[must_use]
    pub fn confirm_timeout(mut self, value: Period) -> Self {
        self.session.confirm_timeout = value;
        self
    }

    /// Timeout after which a matching OPERATE fails with
    /// [`CommandStatus::Timeout`](crate::app::control::CommandStatus::Timeout)
    /// (default: 5 seconds)
    #[must_use]
    pub fn select_timeout(mut self, value: Period) -> Self {
        self.session.select_timeout = value;
        self
    }

    /// Respond to requests sent to the self address (default: `false`)
    ///
    /// On a channel of several outstations, only the first one added that enables it answers.
    #[must_use]
    pub fn respond_to_self_address(mut self, value: bool) -> Self {
        self.respond_to_self_address = value;
        self
    }

    /// Process valid broadcast requests (default: `false`)
    #[must_use]
    pub fn process_broadcast(mut self, value: bool) -> Self {
        self.session.process_broadcast = value;
        self
    }

    /// Process ENABLE/DISABLE UNSOLICITED requests and produce unsolicited responses
    /// (default: `false`)
    ///
    /// When enabled, the outstation sends a null unsolicited response at startup until the master
    /// confirms it, then reports events unsolicited for the classes the master enables.
    #[must_use]
    pub fn support_unsolicited(mut self, value: bool) -> Self {
        self.support_unsolicited = value;
        self
    }

    /// Process every request as if it came from the configured master address (default: `false`)
    ///
    /// This can make the configuration of some systems easier, but shouldn't be used when
    /// unsolicited reporting is also required.
    #[must_use]
    pub fn respond_to_any_master(mut self, value: bool) -> Self {
        self.session.respond_to_any_master = value;
        self
    }

    /// Number of non-regenerated unsolicited retries to perform; `None` retries without limit
    /// (default: `None`)
    #[must_use]
    pub fn max_unsolicited_retries(mut self, value: Option<usize>) -> Self {
        self.session.max_unsolicited_retries = value;
        self
    }

    /// Time to wait after a failed unsolicited response series before starting another series
    /// (default: 5 seconds)
    #[must_use]
    pub fn unsolicited_retry_delay(mut self, value: Period) -> Self {
        self.session.unsolicited_retry_delay = value;
        self
    }

    /// How long to gather events before starting an unsolicited response series; `None` sends as
    /// soon as an event is queued (default: `None`)
    #[must_use]
    pub fn unsolicited_hold(mut self, value: Option<UnsolicitedHold>) -> Self {
        self.session.unsolicited_hold = value;
        self
    }

    /// The most controls of one request that are selected or operated; `None` means no limit
    /// (default: `None`)
    ///
    /// The controls past it don't reach the application and are echoed with
    /// [`CommandStatus::TooManyOps`](crate::app::control::CommandStatus::TooManyOps). A SELECT
    /// with any of them selects nothing.
    ///
    /// Whatever the limit, a control request, even one that gets no response, is refused whole if
    /// its echo wouldn't fit a solicited response
    /// ([`solicited_buffer_size`](Self::solicited_buffer_size)).
    #[must_use]
    pub fn max_controls_per_request(mut self, value: Option<u16>) -> Self {
        self.session.max_controls_per_request = value;
        self
    }

    /// The most object headers a request other than a READ may carry (default: 128)
    ///
    /// A request with more is rejected whole; any response to it sets IIN2.2 (PARAMETER_ERROR).
    #[must_use]
    pub fn max_non_read_headers(mut self, value: u16) -> Self {
        self.session.max_non_read_headers = value;
        self
    }

    /// Parse empty octet strings encoded as g110v0 or g111v0 (default: false)
    ///
    /// The specification doesn't permit this encoding for values, but some legacy devices write
    /// empty strings with it. Leave this off unless a device needs it: a header of a few bytes can
    /// name up to 65,536 empty values.
    #[must_use]
    pub fn parse_zero_length_strings(mut self, value: bool) -> Self {
        self.parse_zero_length_strings = value;
        self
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
