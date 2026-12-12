// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::context::SessionContext;
use super::response::ResponseSlot;
use super::state::{RetryCounter, UnsolicitedState, UnsolicitedWaitKind};
use crate::app::{ControlField, Iin, ResponseFunction, ResponseHeader, Sequence};
use crate::outstation::config::UnsolicitedHold;
use crate::outstation::database::details::WriteProgress;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::traits::OutstationApplication;
use crate::util::clock::MonotonicTime;

impl<A: OutstationApplication, D: DatabaseAccess> SessionContext<A, D> {
    pub(super) fn new_unsolicited_retry_deadline(&self) -> MonotonicTime {
        self.config.unsolicited_retry_delay.deadline(self.now)
    }

    /// With a hold configured, start it when events arrive in the enabled classes and end it
    /// when none are left unwritten, while unsolicited responses with events may be sent.
    ///
    /// Each poll that waits for a confirm calls this, and idle polls do it as they decide whether
    /// to send, so the hold starts when the events arrive, whatever the phase.
    pub(super) fn track_unsolicited_hold(&mut self) {
        let Some(hold) = self.config.unsolicited_hold else {
            return;
        };
        if matches!(
            self.state.unsolicited,
            UnsolicitedState::Ready | UnsolicitedState::Holding(_)
        ) {
            self.hold_for_events(hold);
        }
    }

    /// Bring the hold in step with the unwritten events of the enabled classes, returning how
    /// many there are: none end it (a READ took them, or a DISABLE removed their classes), and
    /// the first ones start it. Later ones don't restart it, which gives the master a guaranteed
    /// update time (IEEE 1815-2012 4.6.2.2 a).
    fn hold_for_events(&mut self, hold: UnsolicitedHold) -> usize {
        let classes = self.state.enabled_unsolicited_classes;
        let unwritten = if classes.any() {
            self.db.with_database(|db| db.unwritten_events(classes))
        } else {
            0
        };
        self.state.unsolicited = match self.state.unsolicited {
            _ if unwritten == 0 => UnsolicitedState::Ready,
            UnsolicitedState::Ready => UnsolicitedState::Holding(hold.deadline(self.now)),
            state => state,
        };
        unwritten
    }

    /// Try to publish a NULL or event unsolicited response into `unsol`.
    ///
    /// A retry delay, or a hold that hasn't expired or reached its count, leaves its deadline in
    /// `self.state.unsolicited`, so `Waiting::deadline` reports it.
    pub(super) fn stage_unsolicited(
        &mut self,
        unsol: &mut ResponseSlot,
    ) -> Option<(Sequence, UnsolicitedWaitKind)> {
        // when the leftovers of a batch that doesn't fit one response are due
        let batch_deadline = match self.state.unsolicited {
            UnsolicitedState::Disabled => return None,
            UnsolicitedState::NullRequired => return Some(self.stage_null_unsolicited(unsol)),
            // the series after a failed one isn't held
            UnsolicitedState::RetryDelay(deadline) => {
                if !self.has_reached(deadline) {
                    return None;
                }
                self.now
            }
            UnsolicitedState::Ready | UnsolicitedState::Holding(_) => {
                match self.config.unsolicited_hold {
                    None => self.now,
                    Some(hold) => {
                        let unwritten = self.hold_for_events(hold);
                        match self.state.unsolicited {
                            UnsolicitedState::Holding(deadline)
                                if self.has_reached(deadline)
                                    || hold.is_count_reached(unwritten) =>
                            {
                                deadline
                            }
                            _ => return None,
                        }
                    }
                }
            }
        };
        self.stage_unsolicited_events(unsol, batch_deadline)
    }

    fn next_unsolicited_header(&mut self) -> ResponseHeader {
        let seq = self.state.unsolicited_seq.increment();
        ResponseHeader::new(
            ControlField::unsolicited_response(seq),
            ResponseFunction::UnsolicitedResponse,
            Iin::default(),
        )
    }

    fn stage_null_unsolicited(
        &mut self,
        unsol: &mut ResponseSlot,
    ) -> (Sequence, UnsolicitedWaitKind) {
        let header = self.next_unsolicited_header();
        let seq = self.publish_unsolicited(unsol.empty(header));
        (seq, UnsolicitedWaitKind::Null)
    }

    /// Publish the events of the enabled classes, if any, into `unsol`. Events left over because
    /// they don't fit go when `batch_deadline` is reached, with a hold configured, so no event
    /// waits more than one hold; otherwise the next events start a new hold, if there is one.
    fn stage_unsolicited_events(
        &mut self,
        unsol: &mut ResponseSlot,
        batch_deadline: MonotonicTime,
    ) -> Option<(Sequence, UnsolicitedWaitKind)> {
        // also when nothing fits, so an expired deadline isn't left to report while idle
        self.state.unsolicited = UnsolicitedState::Ready;

        if !self.state.enabled_unsolicited_classes.any() {
            return None;
        }

        let classes = self.state.enabled_unsolicited_classes;
        let (result, staged) = unsol.build(|cursor| {
            Ok(self
                .db
                .with_database(|db| db.write_unsolicited(classes, cursor)))
        });

        let (count, progress) = result.unwrap_or((0, WriteProgress::Complete));
        if count == 0 {
            return None;
        }
        if progress == WriteProgress::Partial && self.config.unsolicited_hold.is_some() {
            self.state.unsolicited = UnsolicitedState::Holding(batch_deadline);
        }

        let header = self.next_unsolicited_header();
        let seq = self.publish_unsolicited(staged.with_header(header));
        Some((
            seq,
            UnsolicitedWaitKind::Events {
                retries: RetryCounter::new(self.config.max_unsolicited_retries),
            },
        ))
    }
}
