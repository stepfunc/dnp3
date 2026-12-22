// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{FileStatus, FunctionCode, Group70Var4, Group70Var5, Group70Var6, Sequence};
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::session::core_harness::{create_association, MasterHarness, TestMaster};
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::{empty_response, free_format, free_format_response};
use crate::master::tests::harness::AssocInfoEvent;
use crate::master::{FileError, TaskError, TaskType};
use crate::util::test_support::named_case;

/// A master with an association that runs no automatic tasks
pub(crate) fn quiet_association() -> TestMaster {
    create_association(AssociationConfig::quiet())
}

/// What the application's diagnostics see of a task of `task` whose first request had `function`
/// and sequence 0, when it ends with `result`: on success, the sequence of its last request
pub(crate) fn task_events(
    task: TaskType,
    function: FunctionCode,
    result: Result<u8, TaskError>,
) -> [AssocInfoEvent; 2] {
    let end = match result {
        Ok(last) => AssocInfoEvent::TaskSuccess(task, function, Sequence::new(last)),
        Err(err) => AssocInfoEvent::TaskFailure(task, err),
    };
    [
        AssocInfoEvent::TaskStart(task, function, Sequence::new(0)),
        end,
    ]
}

/// A response that fails a single-request file task, with its name and the error the requester
/// gets
pub(crate) type FailureCase = (&'static str, Vec<u8>, FileError);

/// Run each case on a new association: `request` makes the request, expects it, and answers it with
/// the case's response. The requester gets the case's error, and the application's diagnostics see
/// the task of `task`, whose request had `function`, fail
pub(crate) fn expect_failures<T, F>(
    task: TaskType,
    function: FunctionCode,
    cases: Vec<FailureCase>,
    request: F,
) where
    T: 'static,
    F: Fn(&mut MasterHarness, &[u8]) -> Slot<Result<T, FileError>>,
{
    for (name, response, error) in cases {
        named_case(name, || {
            let mut master = quiet_association();
            let mut harness = master.begin();
            let result = request(&mut harness, &response);

            assert_eq!(result.take().map(|x| x.map(|_| ())), Some(Err(error)));
            let failed = Err(task_failure(error).into());
            assert_eq!(
                harness.assoc_events.pop(),
                task_events(task, function, failed)
            );
        });
    }
}

/// What the application's diagnostics see when a file task fails with `error`: an operation that
/// failed for a status the outstation refused it with or a transfer the master ended, and an
/// unexpected response for one that doesn't match the request
fn task_failure(error: FileError) -> TaskErrorDetail {
    match error.0 {
        FileErrorDetail::Task(err) => err,
        FileErrorDetail::BadStatus(_)
        | FileErrorDetail::NoPermission
        | FileErrorDetail::AbortByUser
        | FileErrorDetail::MaxLengthExceeded => TaskErrorDetail::OperationFailed,
        FileErrorDetail::WrongHandle
        | FileErrorDetail::BadBlockNum
        | FileErrorDetail::BadBlockSize => TaskErrorDetail::UnexpectedResponseHeaders,
    }
}

pub(crate) fn last_block(block: u32) -> u32 {
    (1 << 31) | block
}

pub(crate) fn file_status_response(
    seq: u8,
    file_handle: u32,
    file_size: u32,
    max_block_size: u16,
    status_code: FileStatus,
) -> Vec<u8> {
    free_format_response(
        Sequence::new(seq),
        &Group70Var4 {
            file_handle,
            file_size,
            max_block_size,
            request_id: 0,
            status_code,
            text: b"",
        },
    )
}

pub(crate) fn file_transport_response(
    seq: u8,
    file_handle: u32,
    block_number: u32,
    file_data: &[u8],
) -> Vec<u8> {
    free_format_response(
        Sequence::new(seq),
        &Group70Var5 {
            file_handle,
            block_number,
            file_data,
        },
    )
}

pub(crate) fn file_transport_status_response(
    seq: u8,
    file_handle: u32,
    block_number: u32,
    status_code: FileStatus,
) -> Vec<u8> {
    free_format_response(
        Sequence::new(seq),
        &Group70Var6 {
            file_handle,
            block_number,
            status_code,
            text: b"",
        },
    )
}

/// The response to AUTHENTICATE_FILE with `auth_key`, as the standard gives it: no strings, and
/// zeros in their offsets and sizes
pub(crate) fn auth_response(seq: u8, auth_key: u32) -> Vec<u8> {
    let mut object = vec![0; 8];
    object.extend(auth_key.to_le_bytes());
    let mut response = empty_response(Sequence::new(seq));
    response.extend(free_format(70, 2, &object));
    response
}
