// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Stands in for the errors of a file request in a build without file transfer: no request is made,
//! so the only errors are those a program makes of a task's

use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorKind;

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum FileErrorDetail {
    /// Generic task error occurred
    #[error("{0}")]
    Task(TaskErrorDetail),
}

impl FileErrorDetail {
    pub(super) fn kind(self) -> FileErrorKind {
        let Self::Task(err) = self;
        FileErrorKind::Task(err.kind())
    }
}

impl From<TaskErrorDetail> for FileErrorDetail {
    fn from(err: TaskErrorDetail) -> Self {
        Self::Task(err)
    }
}
