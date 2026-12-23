// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{FileStatus, FunctionCode, PermissionSet, Permissions, Timestamp};
use crate::master::OpenMode;

use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::tests::harness::requests::{open_file_request, OpenFields};
use crate::master::{AuthKey, FileHandle, OpenFile, OpenFileRequest, TaskType};

// catches a request that misplaces any of its fields, and an open file taken from the wrong fields
// of the response
#[test]
fn open_sends_every_field_and_returns_the_open_file() {
    for (file_mode, mode) in [(OpenMode::Write, 0x02), (OpenMode::Append, 0x03)] {
        let mut master = super::quiet_association();
        let mut harness = master.begin();
        let open = harness.open_file(
            OpenFileRequest::new("f.txt", file_mode, Permissions::same(PermissionSet::all()))
                .auth_key(AuthKey::new(0x01020304))
                .file_size(0x0A0B0C0D)
                .time_created(Timestamp::new(0x1011_1213_1415))
                .max_block_size(0x0E0F),
        );
        harness.expect_write_and_respond(
            &[
                0xC0, 0x19, 70, 3, 0x5B, 0x01, 0x1F, 0x00, // header, length = 31
                0x1A, 0x00, 0x05, 0x00, // file name offset and size
                0x15, 0x14, 0x13, 0x12, 0x11, 0x10, // time of creation
                0xFF, 0x01, // permissions
                0x04, 0x03, 0x02, 0x01, // auth key
                0x0D, 0x0C, 0x0B, 0x0A, // file size
                mode, 0x00, // mode
                0x0F, 0x0E, // max block size
                b'S', b'F', // request id
                b'f', b'.', b't', b'x', b't', // file name
            ],
            &super::file_status_response(0, 0xDEADCAFE, 7, 128, FileStatus::Success),
        );

        assert_eq!(
            open.take(),
            Some(Ok(OpenFile {
                file_handle: FileHandle::new(0xDEADCAFE),
                max_block_size: 128,
                file_size: 7,
            }))
        );
        assert_eq!(
            harness.assoc_events.pop(),
            super::task_events(TaskType::FileOpen, FunctionCode::OpenFile, Ok(0))
        );
    }
}

// catches a default size of 0, which says that nothing will be written, so that an outstation may
// fail the transfer, and a default time other than 0, which would claim to know it
#[test]
fn open_says_by_default_that_the_size_and_time_are_unknown() {
    for (file_mode, mode) in [(OpenMode::Write, 2), (OpenMode::Append, 3)] {
        let mut master = super::quiet_association();
        let mut harness = master.begin();
        let _open = harness.open_file(OpenFileRequest::new(
            "f.txt",
            file_mode,
            Permissions::default(),
        ));
        let fields = OpenFields {
            auth_key: 0,
            file_size: 0xFFFF_FFFF,
            mode,
            max_block_size: u16::MAX,
            permissions: 0,
        };
        harness.expect_write_and_respond(
            &open_file_request(0, "f.txt", fields),
            &super::file_status_response(0, 1, 0, 128, FileStatus::Success),
        );
    }
}

// catches an open that succeeds with a status other than success, or with a response of another
// variation; and, with other fields than the test above, a request that writes a fixed mode or
// size
#[test]
fn open_fails_on_a_bad_status_or_an_unexpected_variation() {
    let cases = vec![
        (
            "permission denied",
            super::file_status_response(0, 21, 0, 512, FileStatus::PermissionDenied),
            FileErrorDetail::BadStatus(FileStatus::PermissionDenied).into(),
        ),
        (
            "file locked",
            super::file_status_response(0, 21, 0, 512, FileStatus::FileLocked),
            FileErrorDetail::BadStatus(FileStatus::FileLocked).into(),
        ),
        (
            "unexpected variation",
            super::auth_response(0, 1),
            TaskErrorDetail::UnexpectedResponseHeaders.into(),
        ),
    ];
    super::expect_failures(
        TaskType::FileOpen,
        FunctionCode::OpenFile,
        cases,
        |harness, response| {
            let open = harness.open_file(
                OpenFileRequest::new("test.txt", OpenMode::Write, Permissions::default())
                    .file_size(42)
                    .max_block_size(512),
            );
            harness.expect_write_and_respond(&write_request(), response);
            open
        },
    );
}

/// The request to open "test.txt", 42 bytes, to write with blocks of up to 512 bytes, with
/// sequence 0
fn write_request() -> Vec<u8> {
    let open = OpenFields {
        auth_key: 0,
        file_size: 42,
        mode: 2,
        max_block_size: 512,
        permissions: 0,
    };
    open_file_request(0, "test.txt", open)
}
