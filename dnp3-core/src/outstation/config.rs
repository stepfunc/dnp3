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
    pub(crate) confirm_timeout: Period,
    pub(crate) select_timeout: Period,
    pub(crate) respond_to_self_address: bool,
    pub(crate) process_broadcast: bool,
    pub(crate) support_unsolicited: bool,
    pub(crate) respond_to_any_master: bool,
    pub(crate) max_unsolicited_retries: Option<usize>,
    pub(crate) unsolicited_retry_delay: Period,
    pub(crate) unsolicited_hold: Option<UnsolicitedHold>,
    pub(crate) max_controls_per_request: Option<u16>,
    pub(crate) max_non_read_headers: u16,
    pub(crate) parse_zero_length_strings: bool,
}

/// How long the outstation gathers events before it starts an unsolicited response series
///
/// The first event queued in a class the master enabled starts the hold, and later events don't
/// restart it. When the hold expires, the outstation reports every event queued in the enabled
/// classes. With a count, it reports them as soon as that many are queued in the enabled classes
/// together, without waiting for the hold to expire.
///
/// Events that don't fit one response go right after its confirm. The hold applies only to the
/// start of a new series: the null unsolicited response at startup, retries, and the series after
/// a failed one's retry delay aren't held.
///
/// An event never goes later than its hold. It can go sooner when the events held before it leave
/// the queue (taken by a READ, returned and read again, disabled, or dropped when their class
/// overflows) before the outstation looks again, since it then keeps their deadline.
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
            outstation_address,
            master_address: Self::DEFAULT_MASTER_ADDRESS,
            solicited_buffer_size: BufferSize::default(),
            unsolicited_buffer_size: BufferSize::default(),
            confirm_timeout: Self::DEFAULT_TIMEOUT,
            select_timeout: Self::DEFAULT_TIMEOUT,
            respond_to_self_address: false,
            process_broadcast: false,
            support_unsolicited: false,
            respond_to_any_master: false,
            max_unsolicited_retries: None,
            unsolicited_retry_delay: Self::DEFAULT_UNSOLICITED_RETRY_DELAY,
            unsolicited_hold: None,
            max_controls_per_request: None,
            max_non_read_headers: Self::DEFAULT_MAX_NON_READ_HEADERS,
            parse_zero_length_strings: false,
        }
    }

    /// Address of the master the outstation answers (default: 1)
    ///
    /// The outstation discards a request from any other master, unless
    /// [`respond_to_any_master`](Self::respond_to_any_master) is on. A session begun with another
    /// master address uses that address instead: in `dnp3`, a TCP client given one with
    /// `ConnectionInfo::master_address`, and in `dnp3-core`, `Outstation::begin_session`.
    #[must_use]
    pub fn master_address(self, value: EndpointAddress) -> Self {
        Self {
            master_address: value,
            ..self
        }
    }

    /// Size of the buffer for transmitted solicited responses (default: [`BufferSize::default`])
    ///
    /// If an event can't fit as the first event in an empty response fragment, the outstation
    /// drops it with a warning and goes on with the events after it. The size of the solicited or
    /// unsolicited buffer being written decides whether it fits. Only an octet string event can
    /// be that large: one of 255 bytes needs a buffer of 266 bytes.
    #[must_use]
    pub fn solicited_buffer_size(self, value: BufferSize) -> Self {
        Self {
            solicited_buffer_size: value,
            ..self
        }
    }

    /// Size of the buffer for transmitted unsolicited responses (default: [`BufferSize::default`])
    ///
    /// An event that can't fit an empty unsolicited response fragment is dropped when an
    /// unsolicited response meets it, as [`solicited_buffer_size`](Self::solicited_buffer_size)
    /// describes.
    #[must_use]
    pub fn unsolicited_buffer_size(self, value: BufferSize) -> Self {
        Self {
            unsolicited_buffer_size: value,
            ..self
        }
    }

    /// Confirm timeout for solicited and unsolicited responses (default: 5 seconds)
    #[must_use]
    pub fn confirm_timeout(self, value: Period) -> Self {
        Self {
            confirm_timeout: value,
            ..self
        }
    }

    /// Timeout after which a matching OPERATE fails with
    /// [`CommandStatus::Timeout`](crate::app::control::CommandStatus::Timeout)
    /// (default: 5 seconds)
    #[must_use]
    pub fn select_timeout(self, value: Period) -> Self {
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
    pub fn respond_to_self_address(self, value: bool) -> Self {
        Self {
            respond_to_self_address: value,
            ..self
        }
    }

    /// Process valid broadcast requests (default: `false`)
    #[must_use]
    pub fn process_broadcast(self, value: bool) -> Self {
        Self {
            process_broadcast: value,
            ..self
        }
    }

    /// Process ENABLE/DISABLE UNSOLICITED requests and produce unsolicited responses
    /// (default: `false`)
    ///
    /// When enabled, the outstation sends a null unsolicited response when it starts, repeating it
    /// until the master confirms it, and reports events in unsolicited responses only for the
    /// classes the master enables. Both carry over from one session to the next. When disabled, it
    /// answers ENABLE/DISABLE UNSOLICITED requests with IIN2.0 (NO_FUNC_CODE_SUPPORT).
    #[must_use]
    pub fn support_unsolicited(self, value: bool) -> Self {
        Self {
            support_unsolicited: value,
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

    /// How long to gather events before starting an unsolicited response series; `None` sends as
    /// soon as an event is queued (default: `None`)
    ///
    /// An event never goes later than its hold, and can go sooner as [`UnsolicitedHold`] says.
    #[must_use]
    pub fn unsolicited_hold(self, value: Option<UnsolicitedHold>) -> Self {
        Self {
            unsolicited_hold: value,
            ..self
        }
    }

    /// The most controls of one request that are selected or operated; `None` means no limit
    /// (default: `None`)
    ///
    /// The controls past it don't reach the application and are echoed with
    /// [`CommandStatus::TooManyOps`](crate::app::control::CommandStatus::TooManyOps). A SELECT
    /// with any of them selects nothing, so the OPERATE that follows it echoes every control with
    /// [`CommandStatus::NoSelect`](crate::app::control::CommandStatus::NoSelect).
    ///
    /// Whatever the limit, the outstation accepts a control request, even a
    /// DIRECT_OPERATE_NO_RESPONSE, only if the echo of its controls fits a solicited response
    /// ([`solicited_buffer_size`](Self::solicited_buffer_size)). It refuses a longer one whole,
    /// without passing any of its controls to the application.
    #[must_use]
    pub fn max_controls_per_request(self, value: Option<u16>) -> Self {
        Self {
            max_controls_per_request: value,
            ..self
        }
    }

    /// The most object headers a request other than a READ may carry (default: 128)
    ///
    /// A request with more is rejected whole: none of it is processed. It's answered with IIN2.2
    /// (PARAMETER_ERROR), unless it's a broadcast or its function has no response.
    #[must_use]
    pub fn max_non_read_headers(self, value: u16) -> Self {
        Self {
            max_non_read_headers: value,
            ..self
        }
    }

    /// Parse empty octet strings encoded as g110v0 or g111v0 (default: false)
    ///
    /// The specification doesn't permit this encoding for values, but some legacy devices report or
    /// write empty strings with it. Leave this off unless a device needs it: a g110v0 range carries
    /// no value bytes, so a header of a few bytes names up to 65,536 empty values.
    ///
    /// An ASSIGN_CLASS of octet strings by range doesn't depend on this setting.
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
