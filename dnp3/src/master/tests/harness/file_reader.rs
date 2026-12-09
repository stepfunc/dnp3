// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::oneshot;

use crate::master::{FileAction, FileError, FileReader};

/// What a file reader was told, in order
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ReaderEvent {
    Opened(u32),
    Block(u32, Vec<u8>),
    Aborted(FileError),
    Completed,
}

/// A file reader that records what it's told, and continues every file and block
#[derive(Clone, Default)]
pub(crate) struct RecordingReader(Arc<Mutex<Vec<ReaderEvent>>>);

impl RecordingReader {
    /// Take what the reader was told since the last call
    pub(crate) fn pop(&self) -> Vec<ReaderEvent> {
        core::mem::take(&mut *self.lock())
    }

    fn lock(&self) -> MutexGuard<'_, Vec<ReaderEvent>> {
        self.0.lock().unwrap()
    }

    fn record(&self, event: ReaderEvent) -> FileAction {
        self.lock().push(event);
        FileAction::Continue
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

/// The file reader of [`TestApp`]
pub(crate) enum TestFileReader {
    /// records what it's told
    Recording(RecordingReader),
    /// records what it's told, holding the first block it receives until the sender of its
    /// receiver sends or is dropped
    Held(RecordingReader, Option<oneshot::Receiver<()>>),
    /// records its tag in a shared list when it's aborted
    Tagged(char, Arc<Mutex<Vec<(char, FileError)>>>),
}

impl From<RecordingReader> for TestFileReader {
    fn from(reader: RecordingReader) -> Self {
        Self::Recording(reader)
    }
}

impl FileReader for TestFileReader {
    fn opened(&mut self, size: u32) -> FileAction {
        match self {
            Self::Recording(reader) | Self::Held(reader, _) => reader.opened(size),
            Self::Tagged(..) => FileAction::Continue,
        }
    }

    async fn block_received(&mut self, block_num: u32, data: &[u8]) -> FileAction {
        match self {
            Self::Recording(reader) => reader.block_received(block_num, data).await,
            Self::Held(reader, release) => {
                if let Some(release) = release.take() {
                    // released either way
                    drop(release.await);
                }
                reader.block_received(block_num, data).await
            }
            Self::Tagged(..) => FileAction::Continue,
        }
    }

    fn aborted(&mut self, err: FileError) {
        match self {
            Self::Recording(reader) | Self::Held(reader, _) => reader.aborted(err),
            Self::Tagged(tag, aborts) => aborts.lock().unwrap().push((*tag, err)),
        }
    }

    fn completed(&mut self) {
        match self {
            Self::Recording(reader) | Self::Held(reader, _) => reader.completed(),
            Self::Tagged(..) => {}
        }
    }
}
