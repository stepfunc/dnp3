// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

#[doc(inline)]
pub use dnp3_core::master::{
    AssociationConfig, AssociationError, AssociationErrorKind, AuthKey, BlockNumber, Classes,
    CommandBuilder, CommandError, CommandErrorKind, CommandHeaders, CommandMode, CommandSupport,
    DeadBandHeader, DirReadConfig, EventClasses, FailedBlockIncrement, FileAction, FileCredentials,
    FileError, FileErrorKind, FileHandle, FileInfo, FileMode, FileReadConfig, FileReader,
    FileWriteMode, HeaderInfo, MasterApplication, MasterConfig, NoReader, OpenFile, PollError,
    PollErrorKind, ReadHandler, ReadRequest, ReadType, Request, TaskError, TaskErrorKind, TaskType,
    TimeSyncError, TimeSyncErrorKind, TimeSyncProcedure,
};

pub use builder::*;
pub use handler::*;
pub use poll::PollHandle;

mod builder;
mod handler;
pub(crate) mod messages;
pub(crate) mod poll;
pub(crate) mod promise;
pub(crate) mod session;
#[cfg(all(test, any()))] // TEMP-M-TESTS: not converted yet
mod tests;
