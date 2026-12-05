// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{
    FileStatus, FunctionCode, Group70Var2, Group70Var3, PermissionSet, Permissions, Timestamp,
};
use crate::master::error::TaskErrorKind;
use crate::master::file::FileErrorKind;
use crate::master::tasks::file::REQUEST_ID;
use crate::master::{AuthKey, FileError, FileHandle, FileMode, OpenFile, TaskType};
use crate::util::test_support::named_case;

// catches a request that misplaces any of its fields, and an open file taken from the wrong fields
// of the response
#[test]
fn open_sends_every_field_and_returns_the_open_file() {
    let mut harness = super::quiet_association();
    let open = harness.open_file(
        "f.txt",
        AuthKey::new(0x01020304),
        Permissions::same(PermissionSet::all()),
        0x0A0B0C0D,
        FileMode::Append,
        0x0E0F,
    );
    harness.expect_write_and_respond(
        &[
            0xC0, 0x19, 70, 3, 0x5B, 0x01, 0x1F, 0x00, // header, length = 31
            0x1A, 0x00, 0x05, 0x00, // file name offset and size
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // time of creation
            0xFF, 0x01, // permissions
            0x04, 0x03, 0x02, 0x01, // auth key
            0x0D, 0x0C, 0x0B, 0x0A, // file size
            0x03, 0x00, // mode (append)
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
        super::task_events(TaskType::FileOpen, FunctionCode::OpenFile, Ok(()))
    );
}

// catches an open that succeeds with a status other than success, or with a response of another
// variation; and, with other fields than the test above, a request that writes a fixed mode or
// size
#[test]
fn open_fails_on_a_bad_status_or_an_unexpected_variation() {
    let cases: [(&str, Vec<u8>, FileError); 3] = [
        (
            "permission denied",
            super::file_status_response(0, 21, 0, 512, FileStatus::PermissionDenied),
            FileErrorKind::BadStatus(FileStatus::PermissionDenied).into(),
        ),
        (
            "file locked",
            super::file_status_response(0, 21, 0, 512, FileStatus::FileLocked),
            FileErrorKind::BadStatus(FileStatus::FileLocked).into(),
        ),
        (
            "unexpected variation",
            super::response(
                0,
                &Group70Var2 {
                    auth_key: 1,
                    user_name: "",
                    password: "",
                },
            ),
            TaskErrorKind::UnexpectedResponseHeaders.into(),
        ),
    ];
    for (name, response, error) in cases {
        named_case(name, || {
            let mut harness = super::quiet_association();
            let open = harness.open_file(
                "test.txt",
                AuthKey::none(),
                Permissions::default(),
                42,
                FileMode::Write,
                512,
            );
            harness.expect_write_and_respond(&write_request(), &response);

            assert_eq!(open.take(), Some(Err(error)));
            assert_eq!(
                harness.assoc_events.pop(),
                super::task_events(
                    TaskType::FileOpen,
                    FunctionCode::OpenFile,
                    Err(TaskErrorKind::UnexpectedResponseHeaders.into())
                )
            );
        });
    }
}

/// The request to open "test.txt", 42 bytes, to write with blocks of up to 512 bytes, with
/// sequence 0
fn write_request() -> Vec<u8> {
    super::request(
        FunctionCode::OpenFile,
        0,
        &Group70Var3 {
            time_of_creation: Timestamp::zero(),
            permissions: Permissions::default(),
            auth_key: AuthKey::none().into(),
            file_size: 42,
            mode: FileMode::Write,
            max_block_size: 512,
            request_id: REQUEST_ID,
            file_name: "test.txt",
        },
    )
}
