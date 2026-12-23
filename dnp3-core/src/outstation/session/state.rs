// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! State shared by the outstation protocol state machine.

use super::queued::QueuedRead;
use crate::app::parse::parser::HeaderCollection;
use crate::app::EventClasses;
use crate::app::{
    Iin1, ObjectParseError, Period, RequestHeader, ResponseFunction, ResponseHeader, Sequence,
};
use crate::link::header::BroadcastConfirmMode;
use crate::link::EndpointAddress;
use crate::outstation::control::select::Selection;
use crate::transport::FragmentAddr;
use crate::util::clock::MonotonicTime;

/// A control request, with what its function needs to know about the selection.
#[derive(Copy, Clone)]
pub(super) enum ControlRequest {
    Select {
        /// The request's hash, which the selection records to recognize the SELECT's retry.
        request_hash: u64,
    },
    Operate {
        /// The selection that this request ended.
        selection: Selection,
    },
    DirectOperate,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct ResponseSeries {
    pub(super) ecsn: Sequence,
    pub(super) fin: bool,
}

impl ResponseSeries {
    /// The confirm series expected for `header`, if `CON` is set.
    pub(super) fn awaited_by(header: ResponseHeader) -> Option<Self> {
        header.control.con.then_some(Self {
            ecsn: header.control.seq,
            fin: header.control.fin,
        })
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct RetryCounter {
    retries: Option<usize>,
}

impl RetryCounter {
    pub(super) fn new(limit: Option<usize>) -> Self {
        Self { retries: limit }
    }

    pub(super) fn decrement(&mut self) -> bool {
        match self.retries {
            None => true,
            Some(x) => match x.checked_sub(1) {
                Some(remaining) => {
                    self.retries = Some(remaining);
                    true
                }
                None => false,
            },
        }
    }

    /// Allow no further retries.
    pub(super) fn stop(&mut self) {
        self.retries = Some(0);
    }
}

#[derive(Copy, Clone, Debug)]
pub(super) struct LastValidRequest {
    pub(super) seq: Sequence,
    pub(super) request_hash: u64,
}

impl LastValidRequest {
    pub(super) fn new(seq: Sequence, request_hash: u64) -> Self {
        LastValidRequest { seq, request_hash }
    }
}

/// When the outstation may start a series of unsolicited responses with events (IEEE 1815-2012
/// 4.6.2.2).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum UnsolicitedState {
    /// Unsolicited responses are disabled by configuration.
    Disabled,
    /// Must send and get confirmation of the startup NULL unsolicited response first.
    NullRequired,
    /// Sends as soon as events are queued, or with a hold, starts one when they are.
    Ready,
    /// Gathering events until the hold expires at the time, or the count is reached.
    Holding(MonotonicTime),
    /// A series failed, so the next waits for the retry delay to end at the time, with no hold.
    RetryDelay(MonotonicTime),
}

impl UnsolicitedState {
    fn new(enabled: bool) -> Self {
        if enabled {
            Self::NullRequired
        } else {
            Self::Disabled
        }
    }

    /// When the outstation sends next if nothing else changes, while it's idle
    pub(super) fn deadline(self) -> Option<MonotonicTime> {
        match self {
            Self::Holding(deadline) | Self::RetryDelay(deadline) => Some(deadline),
            Self::Disabled | Self::NullRequired | Self::Ready => None,
        }
    }
}

#[derive(Copy, Clone, Debug)]
pub(super) struct SolConfirmWait {
    pub(super) series: ResponseSeries,
    pub(super) deadline: MonotonicTime,
}

/// What kind of unsolicited response is awaiting confirmation.
#[derive(Copy, Clone, Debug)]
pub(super) enum UnsolicitedWaitKind {
    /// Startup NULL unsolicited response: 0 retries, regenerated with a new sequence number on
    /// timeout, and confirming it does not emit event-clear callbacks.
    Null,
    /// Regular event unsolicited response: retried byte-for-byte up to `retries` times.
    Events { retries: RetryCounter },
}

impl UnsolicitedWaitKind {
    pub(super) fn stop_retries(&mut self) {
        if let Self::Events { retries } = self {
            retries.stop();
        }
    }
}

/// What the unsolicited confirm wait expects (IEEE 1815-2012 Table 6-1 rows 20-34).
#[derive(Copy, Clone, Debug)]
pub(super) struct UnsolConfirmWait {
    /// The sequence number of the unsolicited response.
    pub(super) seq: Sequence,
    /// Confirm timeout deadline for the unsolicited response.
    pub(super) deadline: MonotonicTime,
    /// The confirm of a solicited response sent during the wait, if one asked for it.
    pub(super) solicited: Option<ExpectedConfirm>,
    /// Whether this wait is for a NULL response or an event response (with its remaining retries).
    pub(super) kind: UnsolicitedWaitKind,
}

impl UnsolConfirmWait {
    /// The earlier of the unsolicited response's confirm deadline and the expected solicited
    /// confirm's
    pub(super) fn next_deadline(&self) -> MonotonicTime {
        self.solicited.map_or(self.deadline, |expected| {
            expected.deadline.min(self.deadline)
        })
    }
}

/// A solicited response's confirm, expected until the confirm timeout, which runs with the
/// unsolicited confirm wait's timers
#[derive(Copy, Clone, Debug)]
pub(super) struct ExpectedConfirm {
    pub(super) ecsn: Sequence,
    pub(super) deadline: MonotonicTime,
}

/// Tracing span identity for an active confirm wait.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum ConfirmWaitInfo {
    Solicited(Sequence),
    Unsolicited(Sequence),
}

/// The channel's keep-alive (REQUEST_LINK_STATUS) timer, serviced by one station: any message
/// from the master restarts it, and only that station sends the request
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum KeepAlive {
    Disabled,
    Enabled {
        station: EndpointAddress,
        period: Period,
        next: MonotonicTime,
    },
}

impl KeepAlive {
    /// A timer with `period` that `station` services, starting at `now`, or none if either is
    /// missing
    pub(super) fn new(
        period: Option<Period>,
        station: Option<EndpointAddress>,
        now: MonotonicTime,
    ) -> Self {
        match (period, station) {
            (Some(period), Some(station)) => Self::Enabled {
                station,
                period,
                next: period.deadline(now),
            },
            (None, _) | (_, None) => Self::Disabled,
        }
    }

    /// When `station` sends the next request, if it services the timer
    pub(super) fn next_deadline(&self, station: EndpointAddress) -> Option<MonotonicTime> {
        match *self {
            Self::Enabled {
                station: serviced,
                next,
                ..
            } if serviced == station => Some(next),
            Self::Enabled { .. } | Self::Disabled => None,
        }
    }

    /// Whether `station` sends a request at `now`
    pub(super) fn is_due(&self, station: EndpointAddress, now: MonotonicTime) -> bool {
        self.next_deadline(station).is_some_and(|next| now >= next)
    }

    pub(super) fn on_activity(&mut self, now: MonotonicTime) {
        if let Self::Enabled { period, next, .. } = self {
            *next = period.deadline(now);
        }
    }
}

/// A broadcast whose IIN1.0 hasn't been cleared.
#[derive(Copy, Clone)]
enum PendingBroadcast {
    /// The broadcast doesn't require a confirm: the first response that reports it ends it.
    Unconfirmed,
    /// The broadcast requires a confirm: a confirmed response that reported it ends it.
    Mandatory {
        /// A solicited response has carried IIN1.0 for this broadcast.
        solicited_reported: bool,
        /// An unsolicited response has carried IIN1.0 for this broadcast.
        unsolicited_reported: bool,
    },
}

/// IIN1.0 for the last broadcast received. It ends with the first response that reports it, or,
/// when the broadcast requires a confirm, once the master confirms a response that reported it.
#[derive(Default)]
pub(super) struct BroadcastIin(Option<PendingBroadcast>);

impl BroadcastIin {
    pub(super) fn received(&mut self, mode: BroadcastConfirmMode) {
        self.0 = Some(match mode {
            BroadcastConfirmMode::Mandatory => PendingBroadcast::Mandatory {
                solicited_reported: false,
                unsolicited_reported: false,
            },
            BroadcastConfirmMode::Optional | BroadcastConfirmMode::NotRequired => {
                PendingBroadcast::Unconfirmed
            }
        });
    }

    /// IIN1.0 if a broadcast is pending, without reporting it
    pub(super) fn iin(&self) -> Iin1 {
        match self.0 {
            Some(_) => Iin1::BROADCAST,
            None => Iin1::default(),
        }
    }

    /// Report the broadcast in a response: IIN1.0, and in a solicited response, CON if the
    /// broadcast requires a confirm.
    pub(super) fn report(&mut self, header: &mut ResponseHeader) {
        let Some(pending) = &mut self.0 else {
            return;
        };

        header.iin |= Iin1::BROADCAST;

        let PendingBroadcast::Mandatory {
            solicited_reported,
            unsolicited_reported,
        } = pending
        else {
            self.0 = None;
            return;
        };

        match header.function {
            ResponseFunction::Response => {
                header.control.con = true;
                *solicited_reported = true;
            }
            ResponseFunction::UnsolicitedResponse => *unsolicited_reported = true,
        }
    }

    /// The master confirmed a response of this function, which ends the IIN1.0 if such a response
    /// reported it.
    pub(super) fn confirmed(&mut self, function: ResponseFunction) {
        let Some(PendingBroadcast::Mandatory {
            solicited_reported,
            unsolicited_reported,
        }) = self.0
        else {
            return;
        };
        let reported = match function {
            ResponseFunction::Response => solicited_reported,
            ResponseFunction::UnsolicitedResponse => unsolicited_reported,
        };
        if reported {
            self.0 = None;
        }
    }
}

/// State that mutates while the outstation runs.
pub(super) struct SessionState {
    pub(super) restart_iin_asserted: bool,
    pub(super) enabled_unsolicited_classes: EventClasses,
    pub(super) last_valid_request: Option<LastValidRequest>,
    pub(super) selection: Selection,
    pub(super) unsolicited: UnsolicitedState,
    pub(super) unsolicited_seq: Sequence,
    pub(super) queued_read: QueuedRead,
    pub(super) last_recorded_time: Option<MonotonicTime>,
    pub(super) broadcast: BroadcastIin,
}

impl SessionState {
    pub(super) fn new(max_read_headers: usize, unsolicited: bool) -> Self {
        Self {
            enabled_unsolicited_classes: EventClasses::none(),
            restart_iin_asserted: true,
            last_valid_request: None,
            selection: Selection::None,
            unsolicited: UnsolicitedState::new(unsolicited),
            unsolicited_seq: Sequence::default(),
            queued_read: QueuedRead::new(max_read_headers),
            last_recorded_time: None,
            broadcast: BroadcastIin::default(),
        }
    }

    /// Forget what doesn't outlive a communication (TCP) session or an abandoned input: the last
    /// request, a held READ, and the first step of a two-step procedure, which is a SELECT or a
    /// RECORD_CURRENT_TIME
    pub(super) fn reset(&mut self) {
        self.last_valid_request = None;
        self.selection = Selection::None;
        self.last_recorded_time = None;
        self.queued_read.clear();
    }
}

/// A request, classified against the last valid request.
///
/// The headers of a request reach a handler or a selection only through admission.
#[derive(Copy, Clone)]
pub(super) enum FragmentType<'a> {
    MalformedRequest(u64, ObjectParseError),
    NewRead(u64, HeaderCollection<'a>),
    RepeatRead(u64, HeaderCollection<'a>),
    NewNonRead {
        hash: u64,
        objects: HeaderCollection<'a>,
        selection: Selection,
    },
    /// A repeat of a request other than a READ, answered from the stored response.
    Resend,
    Broadcast(Result<HeaderCollection<'a>, ObjectParseError>),
}

/// A fragment from the master, after filtering and classification.
pub(super) enum Intake<'a> {
    /// A request with an unknown function code, answered with IIN2.0.
    UnknownFunction(FragmentAddr, Sequence),
    /// The confirm of a solicited or an unsolicited response.
    Confirm(FragmentAddr, RequestHeader),
    /// A request, for the current phase to answer or hold.
    Request(Received<'a>),
}

#[derive(Copy, Clone)]
pub(super) struct Received<'a> {
    pub(super) from: FragmentAddr,
    pub(super) header: RequestHeader,
    pub(super) fragment: FragmentType<'a>,
}

#[cfg(test)]
mod tests {
    use core::time::Duration;

    use super::*;

    const STATION: EndpointAddress = EndpointAddress::raw(10);
    const OTHER: EndpointAddress = EndpointAddress::raw(20);

    #[test]
    fn keep_alive_disabled_never_becomes_due() {
        let t0 = MonotonicTime::from_elapsed(Duration::ZERO);
        let max = MonotonicTime::from_elapsed(Duration::MAX);

        let mut ka = KeepAlive::new(None, Some(STATION), t0);
        assert_eq!(ka, KeepAlive::Disabled);
        assert_eq!(ka.next_deadline(STATION), None);
        assert!(!ka.is_due(STATION, t0));
        assert!(!ka.is_due(STATION, max));

        ka.on_activity(MonotonicTime::from_elapsed(Duration::from_secs(10)));
        assert_eq!(ka, KeepAlive::Disabled);
        assert_eq!(ka.next_deadline(STATION), None);
        assert!(!ka.is_due(STATION, max));
    }

    #[test]
    fn keep_alive_enabled_transitions() {
        let t0 = MonotonicTime::from_elapsed(Duration::from_secs(5));
        let period = Period::from_secs(60);

        let mut ka = KeepAlive::new(Some(period), Some(STATION), t0);
        let expected_first = MonotonicTime::from_elapsed(Duration::from_secs(65));
        assert_eq!(ka.next_deadline(STATION), Some(expected_first));

        // not due before the deadline
        assert!(!ka.is_due(STATION, t0));
        assert!(!ka.is_due(
            STATION,
            MonotonicTime::from_elapsed(Duration::from_millis(64_999))
        ));

        // due at and after the deadline
        assert!(ka.is_due(STATION, expected_first));
        assert!(ka.is_due(
            STATION,
            MonotonicTime::from_elapsed(Duration::from_secs(70))
        ));

        // activity pushes the deadline forward by the period
        let activity_at = MonotonicTime::from_elapsed(Duration::from_secs(20));
        ka.on_activity(activity_at);
        let expected_second = MonotonicTime::from_elapsed(Duration::from_secs(80));
        assert_eq!(ka.next_deadline(STATION), Some(expected_second));
        assert!(!ka.is_due(STATION, expected_first));
        assert!(ka.is_due(STATION, expected_second));

        // only the station it names services it
        assert_eq!(ka.next_deadline(OTHER), None);
        assert!(!ka.is_due(OTHER, expected_second));
    }
}
