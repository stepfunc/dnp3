// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::sync::{Arc, Mutex};

use crate::app::measurement::{
    AnalogInput, AnalogInputDeadBand, BinaryInput, DoubleBitBinaryInput,
};
use crate::app::{ControlField, ResponseHeader};
use crate::master::{HeaderInfo, ReadAction, ReadHandler, ReadType};

use super::{Entry, Log};

/// A ReadHandler callback, in the order the handler received it
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum ReadEvent {
    BeginFragment(ReadType),
    BinaryInput,
    DoubleBitBinaryInput,
    AnalogInput,
    /// one deadband of a header, and its index
    AnalogInputDeadBand(AnalogInputDeadBand, u16),
    EndFragment(ReadType),
}

/// The callbacks of a fragment of a `read_type` response with one analog input
pub(crate) fn fragment_with_data(read_type: ReadType) -> [ReadEvent; 3] {
    [
        ReadEvent::BeginFragment(read_type),
        ReadEvent::AnalogInput,
        ReadEvent::EndFragment(read_type),
    ]
}

/// What a [`ReadEventHandler`] received, and what it returns from `end_fragment`
#[derive(Default)]
struct Recorded {
    events: Vec<ReadEvent>,
    /// the control field of the header each `end_fragment` received
    ends: Vec<ControlField>,
    action: ReadAction,
}

/// The callbacks a [`ReadEventHandler`] received, and the action it ends each fragment with, which
/// a test changes between fragments
#[derive(Clone)]
pub(crate) struct ReadEventQueue(Arc<Mutex<Recorded>>);

impl ReadEventQueue {
    pub(crate) fn pop(&mut self) -> Vec<ReadEvent> {
        core::mem::take(&mut self.0.lock().unwrap().events)
    }

    /// How many callbacks were received since the last [`Self::pop`]
    pub(crate) fn len(&self) -> usize {
        self.0.lock().unwrap().events.len()
    }

    /// How many of the callbacks received since the last [`Self::pop`] are `event`, leaving them
    /// in the queue
    pub(crate) fn count(&self, event: ReadEvent) -> usize {
        self.0
            .lock()
            .unwrap()
            .events
            .iter()
            .filter(|x| **x == event)
            .count()
    }

    /// The control field of the header each `end_fragment` received since the last call
    pub(crate) fn pop_ends(&mut self) -> Vec<ControlField> {
        core::mem::take(&mut self.0.lock().unwrap().ends)
    }

    /// End each fragment from now on with `action`
    pub(crate) fn set_action(&self, action: ReadAction) {
        self.0.lock().unwrap().action = action;
    }
}

/// Records each ReadHandler callback as a [`ReadEvent`], and in its log if it has one, and ends
/// each fragment with the action its queue is set to, [`ReadAction::Continue`] at first
pub(crate) struct ReadEventHandler {
    recorded: Arc<Mutex<Recorded>>,
    pub(super) log: Option<Log>,
}

impl ReadEventHandler {
    pub(crate) fn new() -> Self {
        Self {
            recorded: Default::default(),
            log: None,
        }
    }

    pub(crate) fn events(&self) -> ReadEventQueue {
        ReadEventQueue(self.recorded.clone())
    }

    fn push(&mut self, event: ReadEvent) {
        self.recorded.lock().unwrap().events.push(event);
        if let Some(log) = &self.log {
            log.push(Entry::Read(event));
        }
    }
}

impl ReadHandler for ReadEventHandler {
    async fn begin_fragment(&mut self, read_type: ReadType, _header: ResponseHeader) {
        self.push(ReadEvent::BeginFragment(read_type));
    }

    async fn end_fragment(&mut self, read_type: ReadType, header: ResponseHeader) -> ReadAction {
        self.push(ReadEvent::EndFragment(read_type));
        let mut recorded = self.recorded.lock().unwrap();
        recorded.ends.push(header.control);
        recorded.action
    }

    fn handle_binary_input(
        &mut self,
        _info: HeaderInfo,
        _iter: &mut dyn Iterator<Item = (BinaryInput, u16)>,
    ) {
        self.push(ReadEvent::BinaryInput);
    }

    fn handle_double_bit_binary_input(
        &mut self,
        _info: HeaderInfo,
        _iter: &mut dyn Iterator<Item = (DoubleBitBinaryInput, u16)>,
    ) {
        self.push(ReadEvent::DoubleBitBinaryInput);
    }

    fn handle_analog_input(
        &mut self,
        _info: HeaderInfo,
        _iter: &mut dyn Iterator<Item = (AnalogInput, u16)>,
    ) {
        self.push(ReadEvent::AnalogInput);
    }

    fn handle_analog_input_dead_band(
        &mut self,
        _info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInputDeadBand, u16)>,
    ) {
        for (value, index) in iter {
            self.push(ReadEvent::AnalogInputDeadBand(value, index));
        }
    }
}
