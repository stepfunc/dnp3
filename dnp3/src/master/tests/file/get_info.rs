// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{
    FileStatus, FileType, FunctionCode, Group70Var2, Group70Var7, PermissionSet, Permissions,
    Timestamp,
};
use crate::master::error::TaskErrorKind;
use crate::master::file::FileErrorKind;
use crate::master::session::core_harness::MasterHarness;
use crate::master::test_fixtures::Slot;
use crate::master::{FileError, FileInfo, TaskType};
use crate::util::test_support::named_case;

/// GET_FILE_INFO of "f.txt" with sequence 0
const GET_INFO_REQUEST: &[u8] = &[
    0xC0, 0x1C, 70, 7, 0x5B, 0x01, 0x19, 0x00, // header, length = 25
    0x14, 0x00, 0x05, 0x00, // file name offset and size
    0x00, 0x00, // file type
    0x00, 0x00, 0x00, 0x00, // file size
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // time of creation
    0x00, 0x00, // permissions
    0xFE, 0xCA, // request id
    b'f', b'.', b't', b'x', b't', // file name
];

/// Ask for the information of "f.txt", expecting the request, and answer it with `response`
fn get_info_with_response(
    harness: &mut MasterHarness,
    response: &[u8],
) -> Slot<Result<FileInfo, FileError>> {
    let info = harness.get_file_info("f.txt");
    harness.expect_write_and_respond(GET_INFO_REQUEST, response);
    info
}

// catches a request that misplaces the file name, and information taken from the wrong fields of
// the response
#[test]
fn get_info_sends_the_file_name_and_returns_the_information() {
    let mut harness = super::quiet_association();
    let response = super::response(
        0,
        &Group70Var7 {
            file_type: FileType::File,
            file_size: 1234,
            time_of_creation: Timestamp::new(5678),
            permissions: Permissions::same(PermissionSet::all()),
            request_id: 0xCAFE,
            file_name: "f.txt",
        },
    );
    let info = get_info_with_response(&mut harness, &response);

    let info = info.take().unwrap().unwrap();
    assert_eq!(info.name, "f.txt");
    assert_eq!(info.file_type, FileType::File);
    assert_eq!(info.size, 1234);
    assert_eq!(info.time_created, Timestamp::new(5678));
    assert_eq!(info.permissions, Permissions::same(PermissionSet::all()));
    assert_eq!(
        harness.assoc_events.pop(),
        super::task_events(TaskType::GetFileInfo, FunctionCode::GetFileInfo, Ok(()))
    );
}

// catches a status object taken for the information, even one reporting success, and a response
// of another variation
#[test]
fn get_info_fails_on_a_response_without_the_information() {
    let not_found = FileStatus::FileNotFound;
    let cases: [(&str, Vec<u8>, FileError); 3] = [
        (
            "status object reporting failure",
            super::file_status_response(0, 0, 0, 0, not_found),
            FileErrorKind::BadStatus(not_found).into(),
        ),
        (
            "status object reporting success",
            super::file_status_response(0, 0, 0, 0, FileStatus::Success),
            FileErrorKind::BadStatus(FileStatus::Success).into(),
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
            let info = get_info_with_response(&mut harness, &response);

            assert_eq!(info.take().map(|x| x.map(|_| ())), Some(Err(error)));
            assert_eq!(
                harness.assoc_events.pop(),
                super::task_events(
                    TaskType::GetFileInfo,
                    FunctionCode::GetFileInfo,
                    Err(TaskErrorKind::UnexpectedResponseHeaders.into())
                )
            );
        });
    }
}
