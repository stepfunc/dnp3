// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::control::CommandStatus;
use crate::app::{Sequence, Timeout};
use crate::util::clock::MonotonicTime;

/// records when a select occurs
#[derive(Copy, Clone)]
pub(crate) struct SelectState {
    /// sequence number of the SELECT
    seq: Sequence,
    /// hash of the SELECT request, which recognizes its retry
    request_hash: u64,
    /// when the selection was made: the first call after the SELECT's callbacks completed, or `None`
    /// until then
    time: Option<MonotonicTime>,
    /// the hash of the object headers
    object_hash: u64,
}

impl SelectState {
    /// A selection whose timeout starts when [`Self::stamp`] is first called
    pub(crate) fn new(seq: Sequence, request_hash: u64, object_hash: u64) -> Self {
        Self {
            seq,
            request_hash,
            time: None,
            object_hash,
        }
    }

    /// Start the timeout at `now`, unless it already started
    pub(crate) fn stamp(&mut self, now: MonotonicTime) {
        self.time.get_or_insert(now);
    }

    pub(crate) fn seq(&self) -> Sequence {
        self.seq
    }

    pub(crate) fn request_hash(&self) -> u64 {
        self.request_hash
    }

    pub(crate) fn match_operate(
        &self,
        now: MonotonicTime,
        timeout: Timeout,
        seq: Sequence,
        object_hash: u64,
    ) -> Result<(), CommandStatus> {
        // the session stamps a selection before it handles the OPERATE, so `now` is only a fallback
        let elapsed = now.checked_duration_since(self.time.unwrap_or(now));

        // check the sequence number
        if self.seq.next() != seq.value() {
            tracing::warn!("received OPERATE with non-consecutive sequence number");
            return Err(CommandStatus::NoSelect);
        }

        // check the object hash
        if self.object_hash != object_hash {
            tracing::warn!("received OPERATE with different header than SELECT");
            return Err(CommandStatus::NoSelect);
        }

        // check the time last
        match elapsed {
            None => {
                tracing::error!("current time is less than time of SELECT, clock error?");
                return Err(CommandStatus::Timeout);
            }
            Some(elapsed) => {
                if elapsed > timeout.into() {
                    tracing::warn!("received valid OPERATE after SELECT timeout");
                    return Err(CommandStatus::Timeout);
                }
            }
        }

        Ok(())
    }
}
