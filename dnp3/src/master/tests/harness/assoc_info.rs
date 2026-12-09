// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::sync::{Arc, Mutex};

use crate::app::FunctionCode;
use crate::master::{TaskError, TaskType};

/// A diagnostic callback, with the value of its sequence number
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum AssocInfoEvent {
    TaskStart(TaskType, FunctionCode, u8),
    TaskSuccess(TaskType, FunctionCode, u8),
    TaskFailure(TaskType, TaskError),
    Unsolicited(bool, u8),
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
        [
            AssocInfoEvent::TaskStart(task, function, seq),
            AssocInfoEvent::TaskSuccess(task, function, seq),
        ]
    })
    .collect()
}

pub(crate) struct AssocInfoEventQueue(pub(super) Arc<Mutex<Vec<AssocInfoEvent>>>);

impl AssocInfoEventQueue {
    pub(crate) fn pop(&mut self) -> Vec<AssocInfoEvent> {
        core::mem::take(&mut *self.0.lock().unwrap())
    }
}
