// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::sync::{Arc, Mutex};

use crate::app::measurement::{
    AnalogInput, AnalogInputDeadBand, BinaryInput, DoubleBitBinaryInput,
};
use crate::app::ResponseHeader;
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

#[derive(Clone)]
pub(crate) struct ReadEventQueue(Arc<Mutex<Vec<ReadEvent>>>);

impl ReadEventQueue {
    pub(crate) fn pop(&mut self) -> Vec<ReadEvent> {
        let mut guard = self.0.lock().unwrap();
        core::mem::take(&mut *guard)
    }

    /// How many callbacks were received since the last [`Self::pop`]
    pub(crate) fn len(&self) -> usize {
        self.0.lock().unwrap().len()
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

/// What a [`ReadEventHandler`] returns from `end_fragment`, which a test changes between fragments
#[derive(Clone, Default)]
pub(crate) struct ReadActionSwitch(Arc<Mutex<ReadAction>>);

impl ReadActionSwitch {
    pub(crate) fn set(&self, action: ReadAction) {
        *self.0.lock().unwrap() = action;
    }

    fn get(&self) -> ReadAction {
        *self.0.lock().unwrap()
    }
}

/// Records each ReadHandler callback as a [`ReadEvent`], and in its log if it has one, and ends
/// each fragment with the action its switch is set to, [`ReadAction::Continue`] at first
pub(crate) struct ReadEventHandler {
    events: Arc<Mutex<Vec<ReadEvent>>>,
    action: ReadActionSwitch,
    pub(super) log: Option<Log>,
}

impl ReadEventHandler {
    pub(crate) fn new() -> Self {
        Self {
            events: Default::default(),
            action: ReadActionSwitch::default(),
            log: None,
        }
    }

    pub(crate) fn events(&self) -> ReadEventQueue {
        ReadEventQueue(self.events.clone())
    }

    /// The switch that sets what `end_fragment` returns
    pub(crate) fn action(&self) -> ReadActionSwitch {
        self.action.clone()
    }

    fn push(&mut self, event: ReadEvent) {
        self.events.lock().unwrap().push(event);
        if let Some(log) = &self.log {
            log.push(Entry::Read(event));
        }
    }
}

impl ReadHandler for ReadEventHandler {
    async fn begin_fragment(&mut self, read_type: ReadType, _header: ResponseHeader) {
        self.push(ReadEvent::BeginFragment(read_type));
    }

    async fn end_fragment(&mut self, read_type: ReadType, _header: ResponseHeader) -> ReadAction {
        self.push(ReadEvent::EndFragment(read_type));
        self.action.get()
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
