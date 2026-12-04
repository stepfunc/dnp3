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
    /// when the selection's timeout started: the first call after the SELECT's callbacks completed
    time: MonotonicTime,
    /// the hash of the object headers
    object_hash: u64,
}

/// A selection that a successful SELECT made, whose timeout hasn't started yet
#[derive(Copy, Clone)]
pub(crate) struct PendingSelect {
    seq: Sequence,
    request_hash: u64,
    object_hash: u64,
}

impl PendingSelect {
    pub(crate) fn new(seq: Sequence, request_hash: u64, object_hash: u64) -> Self {
        Self {
            seq,
            request_hash,
            object_hash,
        }
    }

    /// The selection, with its timeout starting at `time`
    pub(crate) fn start(self, time: MonotonicTime) -> SelectState {
        SelectState::new(self.seq, self.request_hash, time, self.object_hash)
    }
}

impl SelectState {
    fn new(seq: Sequence, request_hash: u64, time: MonotonicTime, object_hash: u64) -> Self {
        Self {
            seq,
            request_hash,
            time,
            object_hash,
        }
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
        let elapsed = now.checked_duration_since(self.time);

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
