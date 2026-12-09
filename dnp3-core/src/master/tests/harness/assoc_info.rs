// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::sync::{Arc, Mutex};

use crate::app::{FunctionCode, Sequence};
use crate::master::{TaskError, TaskType};

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum AssocInfoEvent {
    TaskStart(TaskType, FunctionCode, Sequence),
    TaskSuccess(TaskType, FunctionCode, Sequence),
    TaskFailure(TaskType, TaskError),
    Unsolicited(bool, Sequence),
}

/// The start and success of each default startup task, the first with sequence number `seq`
pub(crate) fn startup_events(seq: u8) -> Vec<AssocInfoEvent> {
    [
        (
            TaskType::DisableUnsolicited,
            FunctionCode::DisableUnsolicited,
        ),
        (TaskType::StartupIntegrity, FunctionCode::Read),
        (TaskType::EnableUnsolicited, FunctionCode::EnableUnsolicited),
    ]
    .into_iter()
    .zip(seq..)
    .flat_map(|((task, function), seq)| {
        let seq = Sequence::new(seq);
        [
            AssocInfoEvent::TaskStart(task, function, seq),
            AssocInfoEvent::TaskSuccess(task, function, seq),
        ]
    })
    .collect()
}

#[derive(Clone)]
pub(crate) struct AssocInfoEventQueue(pub(super) Arc<Mutex<Vec<AssocInfoEvent>>>);

impl AssocInfoEventQueue {
    pub(crate) fn pop(&mut self) -> Vec<AssocInfoEvent> {
        let mut guard = self.0.lock().unwrap();
        core::mem::take(&mut *guard)
    }

    /// How many callbacks were received since the last [`Self::pop`]
    pub(crate) fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}
