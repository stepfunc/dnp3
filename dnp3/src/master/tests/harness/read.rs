// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::sync::{Arc, Mutex};

use crate::app::measurement::AnalogInput;
use crate::app::ResponseHeader;
use crate::master::{HeaderInfo, ReadAction, ReadHandler, ReadType};

/// A ReadHandler callback, in the order the handler received it
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum ReadEvent {
    BeginFragment(ReadType),
    AnalogInput,
    EndFragment(ReadType),
}

pub(crate) struct ReadEventQueue(Arc<Mutex<Vec<ReadEvent>>>);

impl ReadEventQueue {
    pub(crate) fn pop(&mut self) -> Vec<ReadEvent> {
        core::mem::take(&mut *self.0.lock().unwrap())
    }

    /// How many of the callbacks received since the last [`Self::pop`] are `event`, leaving them
    /// in the queue
    pub(crate) fn count(&self, event: ReadEvent) -> usize {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|x| **x == event)
            .count()
    }
}

/// Records each ReadHandler callback as a [`ReadEvent`]
pub(crate) struct ReadEventHandler {
    events: Arc<Mutex<Vec<ReadEvent>>>,
}

impl ReadEventHandler {
    pub(crate) fn new() -> Self {
        Self {
            events: Default::default(),
        }
    }

    pub(crate) fn events(&self) -> ReadEventQueue {
        ReadEventQueue(self.events.clone())
    }

    fn push(&mut self, event: ReadEvent) {
        self.events.lock().unwrap().push(event);
    }
}

impl ReadHandler for ReadEventHandler {
    async fn begin_fragment(&mut self, read_type: ReadType, _header: ResponseHeader) {
        self.push(ReadEvent::BeginFragment(read_type));
    }

    async fn end_fragment(&mut self, read_type: ReadType, _header: ResponseHeader) -> ReadAction {
        self.push(ReadEvent::EndFragment(read_type));
        ReadAction::Continue
    }

    fn handle_analog_input(
        &mut self,
        _info: HeaderInfo,
        _iter: &mut dyn Iterator<Item = (AnalogInput, u16)>,
    ) {
        self.push(ReadEvent::AnalogInput);
    }
}
