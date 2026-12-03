// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{BufferSize, Period, Timeout};
use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::outstation::database::{ClassZeroConfig, EventBufferConfig};

/// Outstation configuration parameters
///
/// Built with [`OutstationConfig::new`] and consuming setters for everything that has a default.
#[derive(Copy, Clone, Debug)]
pub struct OutstationConfig {
    pub(crate) outstation_address: EndpointAddress,
    pub(crate) master_address: EndpointAddress,
    pub(crate) event_buffer_config: EventBufferConfig,
    pub(crate) solicited_buffer_size: BufferSize,
    pub(crate) unsolicited_buffer_size: BufferSize,
    pub(crate) rx_buffer_size: BufferSize,
    pub(crate) decode_level: DecodeLevel,
    pub(crate) confirm_timeout: Timeout,
    pub(crate) select_timeout: Timeout,
    pub(crate) self_address: bool,
    pub(crate) broadcast: bool,
    pub(crate) unsolicited: bool,
    pub(crate) respond_to_any_master: bool,
    pub(crate) max_unsolicited_retries: Option<usize>,
    pub(crate) unsolicited_retry_delay: std::time::Duration,
    pub(crate) keep_alive: Option<Period>,
    pub(crate) max_read_request_headers: Option<u16>,
    pub(crate) max_controls_per_request: Option<u16>,
    pub(crate) class_zero: ClassZeroConfig,
}

impl OutstationConfig {
    const fn default_keep_alive() -> Option<Period> {
        Some(Period::saturating(core::time::Duration::from_secs(60)))
    }

    const fn default_unsolicited_retry_delay() -> core::time::Duration {
        std::time::Duration::from_secs(5)
    }

    /// Default number of object headers supported in a READ request
    pub const DEFAULT_MAX_READ_REQUEST_HEADERS: u16 = 64;
    /// Default confirmation timeout
    pub const DEFAULT_CONFIRM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
    /// Default select timeout
    pub const DEFAULT_SELECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
    /// Default unsolicited retry delay between series
    pub const DEFAULT_UNSOLICITED_RETRY_DELAY: std::time::Duration =
        Self::default_unsolicited_retry_delay();

    /// The configured READ selection limit, raised to the default if it's smaller
    pub(crate) fn read_header_limit(&self) -> u16 {
        self.max_read_request_headers
            .map_or(Self::DEFAULT_MAX_READ_REQUEST_HEADERS, |x| {
                x.max(Self::DEFAULT_MAX_READ_REQUEST_HEADERS)
            })
    }

    /// constructs an `OutstationConfig` with default settings, except for the
    /// master and outstation link addresses which really don't have good defaults
    pub fn new(
        outstation_address: EndpointAddress,
        master_address: EndpointAddress,
        event_buffer_config: EventBufferConfig,
    ) -> Self {
        Self {
            outstation_address,
            master_address,
            event_buffer_config,
            solicited_buffer_size: BufferSize::default(),
            unsolicited_buffer_size: BufferSize::default(),
            rx_buffer_size: BufferSize::default(),
            decode_level: DecodeLevel::nothing(),
            confirm_timeout: Timeout::default(),
            select_timeout: Timeout::default(),
            self_address: false,
            broadcast: true,
            unsolicited: true,
            respond_to_any_master: false,
            max_unsolicited_retries: None,
            unsolicited_retry_delay: Self::DEFAULT_UNSOLICITED_RETRY_DELAY,
            keep_alive: Self::default_keep_alive(),
            max_read_request_headers: None,
            max_controls_per_request: None,
            class_zero: ClassZeroConfig::default(),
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

    /// Size of the buffer for received requests, i.e. the transport reassembly buffer
    /// (default: [`BufferSize::default`])
    #[must_use]
    pub fn rx_buffer_size(self, value: BufferSize) -> Self {
        Self {
            rx_buffer_size: value,
            ..self
        }
    }

    /// Event buffer configuration
    #[must_use]
    pub fn event_buffer_config(self, value: EventBufferConfig) -> Self {
        Self {
            event_buffer_config: value,
            ..self
        }
    }

    /// Initial decoding level (default: [`DecodeLevel::nothing`])
    #[must_use]
    pub fn decode_level(self, value: DecodeLevel) -> Self {
        Self {
            decode_level: value,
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
    #[must_use]
    pub fn self_address(self, value: bool) -> Self {
        Self {
            self_address: value,
            ..self
        }
    }

    /// Process valid broadcast requests (default: `true`)
    #[must_use]
    pub fn broadcast(self, value: bool) -> Self {
        Self {
            broadcast: value,
            ..self
        }
    }

    /// Process ENABLE/DISABLE UNSOLICITED requests and produce unsolicited responses
    /// (default: `true`)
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
    /// (default: [`OutstationConfig::DEFAULT_UNSOLICITED_RETRY_DELAY`])
    #[must_use]
    pub fn unsolicited_retry_delay(self, value: std::time::Duration) -> Self {
        Self {
            unsolicited_retry_delay: value,
            ..self
        }
    }

    /// Period without any link activity before the outstation sends REQUEST_LINK_STATUS;
    /// `None` disables keep-alives (default: 60 seconds)
    #[must_use]
    pub fn keep_alive(self, value: Option<Period>) -> Self {
        Self {
            keep_alive: value,
            ..self
        }
    }

    /// Limits the selections or headers processed in a READ request (default: `None`, which
    /// means [`OutstationConfig::DEFAULT_MAX_READ_REQUEST_HEADERS`])
    ///
    /// Internally, this controls the size of pre-allocated buffers used to process requests. A
    /// minimum value of [`OutstationConfig::DEFAULT_MAX_READ_REQUEST_HEADERS`] is always enforced.
    ///
    /// A READ processed right away counts only the static selections it makes: one per static
    /// header that selects points, and one per class 0 type that has points. Event headers,
    /// and headers that select nothing, don't count. A READ that arrives while the outstation
    /// waits for an unsolicited confirm is held as pending, and holding it counts each header
    /// that parses, event headers included.
    ///
    /// Past the limit, further selections or headers are ignored, the rest are answered, and
    /// the response sets the PARAMETER_ERROR IIN bit. Device attributes (group 0) have a
    /// separate, fixed limit of 32 selections per READ.
    ///
    /// Independent of this limit, a READ whose selection visits more points, events or attribute
    /// sets than a fixed multiple of the database is answered with PARAMETER_ERROR and no
    /// objects.
    #[must_use]
    pub fn max_read_request_headers(self, value: Option<u16>) -> Self {
        Self {
            max_read_request_headers: value,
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

    /// Controls responses to class 0 READ requests (default: [`ClassZeroConfig::default`])
    #[must_use]
    pub fn class_zero(self, value: ClassZeroConfig) -> Self {
        Self {
            class_zero: value,
            ..self
        }
    }
}
