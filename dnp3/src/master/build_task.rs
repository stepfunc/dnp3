// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The file read a handle builds before it's queued, so its reader is told if the request never
//! reaches the master

use crate::master::promise::Promise;
use crate::master::tasks::file::directory::DirectoryResult;
use crate::master::tasks::file::read::{FileReadTask, FileReaderType};
use crate::master::{FileCredentials, FileReadConfig, FileReader};

pub(crate) fn read_file<F: FileReader>(
    remote_file_path: String,
    config: FileReadConfig,
    reader: F,
    credentials: Option<FileCredentials>,
) -> FileReadTask<F, Promise<DirectoryResult>> {
    FileReadTask::start(
        remote_file_path,
        config,
        FileReaderType::user(reader),
        credentials,
    )
}
