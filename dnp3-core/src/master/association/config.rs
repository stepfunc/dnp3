// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::num::NonZeroU16;

use crate::app::EventClasses;
use crate::app::Period;
use crate::app::RetryStrategy;
use crate::master::request::{Classes, TimeSyncProcedure};

/// Configuration for a master association
///
/// Start from [`AssociationConfig::default`] and change it with the setters.
#[derive(Debug, Copy, Clone)]
pub struct AssociationConfig {
    pub(crate) response_timeout: Period,
    pub(crate) disable_unsol_classes: EventClasses,
    pub(crate) enable_unsol_classes: EventClasses,
    pub(crate) startup_integrity_classes: Classes,
    pub(crate) auto_time_sync: Option<TimeSyncProcedure>,
    pub(crate) auto_tasks_retry_strategy: RetryStrategy,
    pub(crate) keep_alive: Option<Period>,
    pub(crate) auto_integrity_scan_on_buffer_overflow: bool,
    pub(crate) event_scan_on_events_available: EventClasses,
    pub(crate) max_queued_user_requests: NonZeroU16,
}

impl AssociationConfig {
    const fn default_max_queued_user_requests() -> NonZeroU16 {
        match NonZeroU16::new(16) {
            Some(value) => value,
            None => NonZeroU16::MIN,
        }
    }

    const DEFAULT_KEEP_ALIVE: Option<Period> = Some(Period::from_secs(60));

    const DEFAULT_RESPONSE_TIMEOUT: Period = Period::from_secs(5);

    /// A configuration with no startup integrity poll, no unsolicited setup and no automatic
    /// scans, so tests see only the requests they make
    #[cfg(test)]
    pub(crate) fn quiet() -> Self {
        Self {
            response_timeout: Self::DEFAULT_RESPONSE_TIMEOUT,
            disable_unsol_classes: EventClasses::none(),
            enable_unsol_classes: EventClasses::none(),
            startup_integrity_classes: Classes::none(),
            auto_time_sync: None,
            auto_tasks_retry_strategy: RetryStrategy::default(),
            keep_alive: None,
            auto_integrity_scan_on_buffer_overflow: false,
            event_scan_on_events_available: EventClasses::none(),
            max_queued_user_requests: Self::default_max_queued_user_requests(),
        }
    }

    /// Timeout for responses on this association (default: 5 seconds)
    ///
    /// An outstation waiting for the confirm of an unsolicited response holds a READ until the
    /// confirm arrives or its confirm timeout passes, and the master confirms no unsolicited
    /// response until its startup integrity poll completes. Set this above the outstation's
    /// unsolicited confirm timeout, or that poll may time out once and be retried when the
    /// outstation has events to report as the master connects.
    ///
    /// The timeout applies to each fragment of a response, not to the whole response. An
    /// outstation that keeps sending fragments that aren't the last can keep a READ, and every
    /// other task on the channel, waiting indefinitely. A read handler can end such a READ by
    /// returning [`ReadAction::Abort`](crate::master::ReadAction::Abort) from
    /// [`ReadHandler::end_fragment`](crate::master::ReadHandler::end_fragment).
    #[must_use]
    pub fn response_timeout(self, value: Period) -> Self {
        Self {
            response_timeout: value,
            ..self
        }
    }

    /// Event classes to disable on startup (default: all)
    #[must_use]
    pub fn disable_unsol_classes(self, value: EventClasses) -> Self {
        Self {
            disable_unsol_classes: value,
            ..self
        }
    }

    /// Event classes to enable on startup (default: all)
    #[must_use]
    pub fn enable_unsol_classes(self, value: EventClasses) -> Self {
        Self {
            enable_unsol_classes: value,
            ..self
        }
    }

    /// Integrity classes to ask for on startup and when an outstation restart is detected
    /// (default: all)
    ///
    /// For conformance, this should be Class 1230.
    #[must_use]
    pub fn startup_integrity_classes(self, value: Classes) -> Self {
        Self {
            startup_integrity_classes: value,
            ..self
        }
    }

    /// Automatic time synchronization based on the NEED_TIME IIN bit; `None` disables it
    /// (default: `None`)
    #[must_use]
    pub fn auto_time_sync(self, value: Option<TimeSyncProcedure>) -> Self {
        Self {
            auto_time_sync: value,
            ..self
        }
    }

    /// Retry strategy for automatic tasks (default: [`RetryStrategy::default`])
    #[must_use]
    pub fn auto_tasks_retry_strategy(self, value: RetryStrategy) -> Self {
        Self {
            auto_tasks_retry_strategy: value,
            ..self
        }
    }

    /// Keep-alive period (default: 60 seconds)
    ///
    /// When no bytes are received for this period, a `REQUEST_LINK_STATUS` request is sent.
    /// `None` disables keep-alives.
    #[must_use]
    pub fn keep_alive(self, value: Option<Period>) -> Self {
        Self {
            keep_alive: value,
            ..self
        }
    }

    /// Perform an integrity scan when `EVENT_BUFFER_OVERFLOW` is detected (default: `true`)
    #[must_use]
    pub fn auto_integrity_scan_on_buffer_overflow(self, value: bool) -> Self {
        Self {
            auto_integrity_scan_on_buffer_overflow: value,
            ..self
        }
    }

    /// Classes to scan automatically when their IIN bit is detected (default: none)
    #[must_use]
    pub fn event_scan_on_events_available(self, value: EventClasses) -> Self {
        Self {
            event_scan_on_events_available: value,
            ..self
        }
    }

    /// Maximum number of user requests (commands, ad hoc reads, ...) queued before
    /// back-pressure fails additional requests with a [`crate::master::TaskError`] (default: 16)
    ///
    /// The association allocates its queue at this size when it's added, so a running master
    /// doesn't allocate to queue a request.
    #[must_use]
    pub fn max_queued_user_requests(self, value: NonZeroU16) -> Self {
        Self {
            max_queued_user_requests: value,
            ..self
        }
    }
}

impl Default for AssociationConfig {
    fn default() -> Self {
        Self {
            response_timeout: Self::DEFAULT_RESPONSE_TIMEOUT,
            disable_unsol_classes: EventClasses::all(),
            enable_unsol_classes: EventClasses::all(),
            startup_integrity_classes: Classes::all(),
            auto_time_sync: None,
            auto_tasks_retry_strategy: RetryStrategy::default(),
            keep_alive: Self::DEFAULT_KEEP_ALIVE,
            auto_integrity_scan_on_buffer_overflow: true,
            event_scan_on_events_available: EventClasses::none(),
            max_queued_user_requests: Self::default_max_queued_user_requests(),
        }
    }
}
