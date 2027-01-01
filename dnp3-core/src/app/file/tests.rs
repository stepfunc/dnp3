// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::*;
use crate::app::FileStatus;
use crate::app::enum_tests::check_wire_table;

const FILE_STATUS: &[(FileStatus, u8)] = &[
    (FileStatus::Success, 0),
    (FileStatus::PermissionDenied, 1),
    (FileStatus::InvalidMode, 2),
    (FileStatus::FileNotFound, 3),
    (FileStatus::FileLocked, 4),
    (FileStatus::TooManyOpen, 5),
    (FileStatus::InvalidHandle, 6),
    (FileStatus::WriteBlockSize, 7),
    (FileStatus::CommLost, 8),
    (FileStatus::CannotAbort, 9),
    (FileStatus::NotOpened, 16),
    (FileStatus::HandleExpired, 17),
    (FileStatus::BufferOverrun, 18),
    (FileStatus::Fatal, 19),
    (FileStatus::BlockSeq, 20),
    (FileStatus::Undefined, 255),
];

#[test]
fn file_status_values_match_the_table() {
    check_wire_table(
        FILE_STATUS,
        0..=u8::MAX,
        FileStatus::new,
        FileStatus::to_u8,
        FileStatus::Other,
    );
}

#[test]
fn file_type_values_match_the_table() {
    check_wire_table(
        &[(FileType::Directory, 0), (FileType::File, 1)],
        0..=u16::MAX,
        FileType::new,
        FileType::to_u16,
        FileType::Other,
    );
}
