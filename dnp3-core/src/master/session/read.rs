// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{Iin, Iin1, Iin2};
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::extract::Delivered;
use crate::master::tasks::ReadTask;
use crate::master::{MasterApplication, ReadAction};

/// What the fragments of a read reported and delivered, which decides its outcome when it completes
#[derive(Default)]
pub(crate) struct ReadOutcome {
    /// the IIN2.0, IIN2.1 and IIN2.2 bits of every fragment
    errors: Iin2,
    /// the IIN1 bits of the last fragment
    iin1: Iin1,
    /// what the fragments delivered to the handler
    delivered: Delivered,
    /// what the handler does with the read after the last fragment
    action: ReadAction,
}

impl ReadOutcome {
    /// Add a fragment with `iin`, which delivered `delivered`, after which the handler decided
    /// `action`
    pub(crate) fn add(&mut self, iin: Iin, delivered: Delivered, action: ReadAction) {
        self.errors |= iin.bad_request_errors();
        self.iin1 = iin.iin1;
        self.delivered.merge(delivered);
        self.action = action;
    }

    /// True if the handler ended the read after the last fragment
    pub(crate) fn is_aborted(&self) -> bool {
        match self.action {
            ReadAction::Abort => true,
            ReadAction::Continue => false,
        }
    }

    /// True if the read returned events, and no fragment reported an IIN2 request error
    /// (IIN2.0 to IIN2.2), so the outstation didn't reject any part of the request
    pub(crate) fn events_without_request_errors(&self) -> bool {
        self.delivered.events && self.errors == Iin2::default()
    }

    /// A read its handler aborted fails, whatever it delivered. A read with errors still succeeds
    /// if it delivered data, or if it's an automatic task
    pub(crate) fn result<A: MasterApplication, S: Completions>(
        &self,
        task: &ReadTask<A, S>,
    ) -> Result<(), TaskErrorDetail> {
        if self.is_aborted() {
            return Err(TaskErrorDetail::ReadAborted);
        }
        if self.errors == Iin2::default() {
            return Ok(());
        }
        if self.delivered.values || !task.fails_without_data() {
            warn!(
                "read completed, but the outstation reported: {}",
                self.errors
            );
            return Ok(());
        }
        Err(TaskErrorDetail::RejectedByIin2(Iin::new(
            self.iin1,
            self.errors,
        )))
    }
}
