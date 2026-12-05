// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{FileStatus, FunctionCode, Group70Var4, Group70Var6};
use crate::master::error::TaskErrorKind;
use crate::master::file::FileErrorKind;
use crate::master::session::core_harness::MasterHarness;
use crate::master::test_fixtures::Slot;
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

// catches a request that misplaces the handle, the block number or its last bit, or the data
#[test]
fn write_block_sends_the_block_and_succeeds() {
    let mut harness = super::quiet_association();
    let write = write_with_response(&mut harness, &block_status_response(FileStatus::Success));

    assert_eq!(write.take(), Some(Ok(())));
    assert_eq!(
        harness.assoc_events.pop(),
        super::task_events(TaskType::FileWriteBlock, FunctionCode::Write, Ok(()))
    );
}

// catches a write that succeeds with a status other than success, or with a response of another
// variation
#[test]
fn write_block_fails_on_a_bad_status_or_an_unexpected_variation() {
    let cases: [(&str, Vec<u8>, FileError); 2] = [
        (
            "bad status",
            block_status_response(FileStatus::BlockSeq),
            FileErrorKind::BadStatus(FileStatus::BlockSeq).into(),
        ),
        (
            "unexpected variation",
            super::response(
                0,
                &Group70Var4 {
                    file_handle: HANDLE,
                    file_size: 0,
                    max_block_size: 0,
                    request_id: 0,
                    status_code: FileStatus::Success,
                    text: "",
                },
            ),
            TaskErrorKind::UnexpectedResponseHeaders.into(),
        ),
    ];
    for (name, response, error) in cases {
        named_case(name, || {
            let mut harness = super::quiet_association();
            let write = write_with_response(&mut harness, &response);

            assert_eq!(write.take(), Some(Err(error)));
            assert_eq!(
                harness.assoc_events.pop(),
                super::task_events(
                    TaskType::FileWriteBlock,
                    FunctionCode::Write,
                    Err(TaskErrorKind::UnexpectedResponseHeaders.into())
                )
            );
        });
    }
}

/// The status of the last block, 2, of [`HANDLE`]
fn block_status_response(status_code: FileStatus) -> Vec<u8> {
    super::response(
        0,
        &Group70Var6 {
            file_handle: HANDLE,
            block_number: super::last_block(2),
            status_code,
            text: "",
        },
    )
}
