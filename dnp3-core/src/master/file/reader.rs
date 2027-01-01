// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::master::file::FileError;

/// Whether a file transfer continues or aborts
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum FileAction {
    /// Abort the operation
    Abort,
    /// Continue the operation
    #[default]
    Continue,
}

#[cfg(feature = "file-transfer")]
impl FileAction {
    pub(crate) fn is_abort(self) -> bool {
        match self {
            Self::Abort => true,
            Self::Continue => false,
        }
    }
}

/// Callbacks for reading a file
///
/// The reader is told how the read ends exactly once: [`Self::completed`] or [`Self::aborted`].
#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
pub trait FileReader {
    /// Called when the file is opened, with the size the outstation reports
    ///
    /// Returning [`FileAction::Abort`] aborts the transfer.
    fn opened(&mut self, size: u32) -> FileAction;

    /// Called with each block received
    ///
    /// Returning [`FileAction::Abort`] aborts the transfer. If this method returns `impl Future`,
    /// it can be written as an `async fn`. The master does nothing else until it completes. Don't
    /// await a request on the same master from it: such a request never completes.
    fn block_received(&mut self, block_num: u32, data: &[u8]) -> impl Future<Output = FileAction>;

    /// Called when the transfer ends early, because of an error or an abort
    ///
    /// It must not wait for another request on the same master.
    fn aborted(&mut self, err: FileError);

    /// Called when the transfer completes successfully
    fn completed(&mut self);
}
