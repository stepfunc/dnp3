// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{FileStatus, FunctionCode, Group70Var5, Sequence};
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::session::core_harness::MasterHarness;
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::free_format_response;
use crate::master::{FileError, FileHandle, TaskType};

/// Every byte of it differs, so a handle written in the wrong byte order shows
const HANDLE: u32 = 0xDEADCAFE;
const OTHER_HANDLE: u32 = 0xDEADCAFF;
/// Its top bit is clear, unlike [`HANDLE`]'s, so a handle written with that bit set shows
const SMALL_HANDLE: u32 = 42;

/// Expected bytes of a CLOSE_FILE request, written out literally
pub(super) fn close_request_bytes_for(control: u8, handle: u32) -> Vec<u8> {
    let mut bytes = vec![
        control, 0x1A, 70, 4, 0x5B, 0x01, 0x0D, 0x00, // header, length = 13
    ];
    bytes.extend_from_slice(&handle.to_le_bytes());
    bytes.extend_from_slice(&[
        0x00, 0x00, 0x00, 0x00, // file size
        0x00, 0x00, // max block size
        b'S', b'F', // request id
        0x00, // status code (success)
    ]);
    bytes
}

/// Close `handle`, expecting the request, and answer it with `response`
fn close_with_response(
    harness: &mut MasterHarness,
    handle: u32,
    response: &[u8],
) -> Slot<Result<(), FileError>> {
    let close = harness.close_file(FileHandle::new(handle));
    harness.expect_write_and_respond(&close_request_bytes_for(0xC0, handle), response);
    close
}

// catches a request that writes the handle wrongly, and a close that fails because the response
// reports a size or block size, which mean nothing for a close
#[test]
fn close_sends_the_handle_and_succeeds_whatever_size_the_response_reports() {
    let mut master = super::quiet_association();
    let mut harness = master.begin();
    let response = super::file_status_response(0, SMALL_HANDLE, 1234, 512, FileStatus::Success);
    let close = close_with_response(&mut harness, SMALL_HANDLE, &response);

    assert_eq!(close.take(), Some(Ok(())));
    assert_eq!(
        harness.assoc_events.pop(),
        super::task_events(TaskType::FileClose, FunctionCode::CloseFile, Ok(0))
    );
}

// catches a close confirmed by a response for another handle, with a bad status, or of another
// variation, and a bad status reported before the wrong handle
#[test]
fn close_fails_on_a_response_that_does_not_confirm_it() {
    let invalid = FileStatus::InvalidHandle;
    let cases = vec![
        (
            "wrong handle",
            super::file_status_response(0, OTHER_HANDLE, 0, 0, FileStatus::Success),
            FileErrorDetail::WrongHandle.into(),
        ),
        (
            "bad status",
            super::file_status_response(0, HANDLE, 0, 0, invalid),
            FileErrorDetail::BadStatus(invalid).into(),
        ),
        (
            "wrong handle and bad status",
            super::file_status_response(0, OTHER_HANDLE, 0, 0, invalid),
            FileErrorDetail::WrongHandle.into(),
        ),
        (
            "unexpected variation",
            free_format_response(
                Sequence::new(0),
                &Group70Var5 {
                    file_handle: HANDLE,
                    block_number: 0,
                    file_data: &[],
                },
            ),
            TaskErrorDetail::UnexpectedResponseHeaders.into(),
        ),
    ];
    super::expect_failures(
        TaskType::FileClose,
        FunctionCode::CloseFile,
        cases,
        |harness, response| close_with_response(harness, HANDLE, response),
    );
}
