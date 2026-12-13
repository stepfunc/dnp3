// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{FileStatus, FunctionCode, Group70Var4, Sequence};
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::session::core_harness::MasterHarness;
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::free_format_response;
use crate::master::{BlockNumber, FileError, FileHandle, TaskType};
use crate::util::test_support::named_case;

const HANDLE: u32 = 0xDEADCAFE;

/// WRITE of block 2, the last, of [`HANDLE`], with data 1, 2, 3, with sequence 0
const WRITE_REQUEST: &[u8] = &[
    0xC0, 0x02, 70, 5, 0x5B, 0x01, 0x0B, 0x00, // header, length = 11
    0xFE, 0xCA, 0xAD, 0xDE, // file handle
    0x02, 0x00, 0x00, 0x80, // block number 2, last
    0x01, 0x02, 0x03, // data
];

/// Write the last block, 2, expecting the request, and answer it with `response`
fn write_with_response(
    harness: &mut MasterHarness,
    response: &[u8],
) -> Slot<Result<(), FileError>> {
    let mut block = BlockNumber::default();
    block.increment().unwrap();
    block.increment().unwrap();
    block.set_last();
    let write = harness.write_file_block(FileHandle::new(HANDLE), block, vec![1, 2, 3]);
    harness.expect_write_and_respond(WRITE_REQUEST, response);
    write
}

// catches a request that misplaces the handle, the block number or its last bit, or the data, and
// a success rejected because it doesn't echo the last bit
#[test]
fn write_block_sends_the_block_and_succeeds() {
    for block in [super::last_block(2), 2] {
        named_case(format!("{block:#010X}"), || {
            let mut master = super::quiet_association();
            let mut harness = master.begin();
            let response = block_status_response(HANDLE, block, FileStatus::Success);
            let write = write_with_response(&mut harness, &response);

            assert_eq!(write.take(), Some(Ok(())));
            assert_eq!(
                harness.assoc_events.pop(),
                super::task_events(TaskType::FileWriteBlock, FunctionCode::Write, Ok(0))
            );
        });
    }
}

// catches a write that succeeds with a status other than success, with a success for another
// file or block, or with a response of another variation; an error status for another file taken
// for this one's; and an error status rejected for its block number or for handle 0, the handle
// reserved for an invalid one
#[test]
fn write_block_fails_on_a_bad_status_or_an_unexpected_variation() {
    let last = super::last_block(2);
    let cases = vec![
        (
            "bad status for another block",
            block_status_response(HANDLE, 1, FileStatus::BlockSeq),
            FileErrorDetail::BadStatus(FileStatus::BlockSeq).into(),
        ),
        (
            "bad status for handle 0",
            block_status_response(0, 0, FileStatus::InvalidHandle),
            FileErrorDetail::BadStatus(FileStatus::InvalidHandle).into(),
        ),
        (
            "bad status for another handle",
            block_status_response(HANDLE + 1, last, FileStatus::Fatal),
            FileErrorDetail::WrongHandle.into(),
        ),
        (
            "success for another handle",
            block_status_response(HANDLE + 1, last, FileStatus::Success),
            FileErrorDetail::WrongHandle.into(),
        ),
        (
            "success for handle 0",
            block_status_response(0, last, FileStatus::Success),
            FileErrorDetail::WrongHandle.into(),
        ),
        (
            "success for another block",
            block_status_response(HANDLE, super::last_block(1), FileStatus::Success),
            FileErrorDetail::BadBlockNum.into(),
        ),
        (
            "unexpected variation",
            free_format_response(
                Sequence::new(0),
                &Group70Var4 {
                    file_handle: HANDLE,
                    file_size: 0,
                    max_block_size: 0,
                    request_id: 0,
                    status_code: FileStatus::Success,
                    text: "",
                },
            ),
            TaskErrorDetail::UnexpectedResponseHeaders.into(),
        ),
    ];
    super::expect_failures(
        TaskType::FileWriteBlock,
        FunctionCode::Write,
        cases,
        write_with_response,
    );
}

/// The status a WRITE is answered with, for this handle and block number
fn block_status_response(handle: u32, block: u32, status_code: FileStatus) -> Vec<u8> {
    super::file_transport_status_response(0, handle, block, status_code)
}
