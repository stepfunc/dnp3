// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::sync::{Arc, Mutex, MutexGuard};

use crate::master::{FileAction, FileError, FileReader};

/// What a file reader was told, in order
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ReaderEvent {
    Opened(u32),
    Block(u32, Vec<u8>),
    Aborted(FileError),
    Completed,
}

#[derive(Default)]
struct ReaderState {
    action: FileAction,
    events: Vec<ReaderEvent>,
}

/// A file reader that records what it's told, and answers each file and block with an action
#[derive(Clone, Default)]
pub(crate) struct RecordingReader(Arc<Mutex<ReaderState>>);

impl RecordingReader {
    /// Take what the reader was told since the last call
    pub(crate) fn pop(&self) -> Vec<ReaderEvent> {
        core::mem::take(&mut self.lock().events)
    }

    /// Answer the file and the blocks that follow with `action`
    pub(crate) fn set_action(&self, action: FileAction) {
        self.lock().action = action;
    }

    fn lock(&self) -> MutexGuard<'_, ReaderState> {
        self.0.lock().unwrap()
    }

    fn record(&self, event: ReaderEvent) -> FileAction {
        let mut state = self.lock();
        state.events.push(event);
        state.action
    }
}

impl FileReader for RecordingReader {
    fn opened(&mut self, size: u32) -> FileAction {
        self.record(ReaderEvent::Opened(size))
    }

    async fn block_received(&mut self, block_num: u32, data: &[u8]) -> FileAction {
        self.record(ReaderEvent::Block(block_num, data.to_vec()))
    }

    fn aborted(&mut self, err: FileError) {
        self.record(ReaderEvent::Aborted(err));
    }

    fn completed(&mut self) {
        self.record(ReaderEvent::Completed);
    }
}
