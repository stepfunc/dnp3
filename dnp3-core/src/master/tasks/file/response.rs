// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::free_format::FreeFormatVariation;
use crate::app::parse::parser::ObjectHeader;
use crate::app::{FileStatus, Group70Var4, Group70Var6};
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::{AuthKey, BlockNumber, FileHandle, OpenFile};

pub(super) fn parse_auth_response(header: ObjectHeader) -> Result<AuthKey, FileErrorDetail> {
    let obj = match header {
        ObjectHeader::FreeFormat(FreeFormatVariation::Group70Var2(obj)) => obj,
        _ => {
            warn!(
                "File AUTHENTICATE response contains unexpected variation: {}",
                header.variation()
            );
            return Err(TaskErrorDetail::UnexpectedResponseHeaders.into());
        }
    };

    if obj.auth_key == 0 {
        warn!("Outstation returned auth key == 0: no permission to access file");
        return Err(FileErrorDetail::NoPermission);
    }

    Ok(AuthKey::new(obj.auth_key))
}

pub(super) fn parse_open_response(header: ObjectHeader) -> Result<OpenFile, FileErrorDetail> {
    let obj = parse_status_object(header, "OPEN")?;

    if obj.status_code != FileStatus::Success {
        warn!("Unable to open file (status code == {:?})", obj.status_code);
        return Err(FileErrorDetail::BadStatus(obj.status_code));
    }

    Ok(OpenFile {
        max_block_size: obj.max_block_size,
        file_handle: FileHandle::new(obj.file_handle),
        file_size: obj.file_size,
    })
}

/// Check that a CLOSE response is the status object for `handle`, and that it reports success
pub(super) fn check_close_response(
    handle: FileHandle,
    header: ObjectHeader<'_>,
) -> Result<(), FileErrorDetail> {
    let obj = parse_status_object(header, "CLOSE")?;
    check_handle(handle, obj.file_handle, "CLOSE")?;

    if obj.status_code != FileStatus::Success {
        warn!(
            "Unable to close file (status code == {:?})",
            obj.status_code
        );
        return Err(FileErrorDetail::BadStatus(obj.status_code));
    }

    Ok(())
}

/// Extract the g70v4 status object that answers an OPEN or CLOSE
fn parse_status_object<'a>(
    header: ObjectHeader<'a>,
    function: &str,
) -> Result<Group70Var4<'a>, FileErrorDetail> {
    match header {
        ObjectHeader::FreeFormat(FreeFormatVariation::Group70Var4(obj)) => Ok(obj),
        _ => {
            warn!(
                "File {function} response contains unexpected variation: {}",
                header.variation()
            );
            Err(TaskErrorDetail::UnexpectedResponseHeaders.into())
        }
    }
}

/// Check a g70v6 that answers a READ or WRITE of the file `handle`, returning `Ok` if it reports
/// success for that file. An error status reports the error, as long as it's for that file or for
/// handle 0, which the standard reserves for an invalid handle (IEEE 1815-2012 4.4.17.1.1): an
/// outstation may report INVALID_HANDLE that way
pub(super) fn check_transport_status(
    handle: FileHandle,
    obj: &Group70Var6,
    function: &str,
) -> Result<(), FileErrorDetail> {
    if obj.status_code != FileStatus::Success {
        if obj.file_handle != 0 {
            check_handle(handle, obj.file_handle, function)?;
        }
        warn!(
            "File {function} failed (status code == {:?})",
            obj.status_code
        );
        return Err(FileErrorDetail::BadStatus(obj.status_code));
    }
    check_handle(handle, obj.file_handle, function)
}

/// Check that a response's `block_number` is `block`, the block of the request, ignoring the last
/// bit, and return it
pub(super) fn check_block(
    block: BlockNumber,
    block_number: u32,
    function: &str,
) -> Result<BlockNumber, FileErrorDetail> {
    let received = BlockNumber::from_raw(block_number);
    if received.number() != block.number() {
        warn!(
            "File {function} response is for block {}, expected {}",
            received.number(),
            block.number()
        );
        return Err(FileErrorDetail::BadBlockNum);
    }
    Ok(received)
}

/// Check that a response's `file_handle` is `handle`, the file of the request
pub(super) fn check_handle(
    handle: FileHandle,
    file_handle: u32,
    function: &str,
) -> Result<(), FileErrorDetail> {
    if file_handle != u32::from(handle) {
        warn!(
            "File {function} response has handle {file_handle:#010X}, expected {:#010X}",
            u32::from(handle)
        );
        return Err(FileErrorDetail::WrongHandle);
    }
    Ok(())
}
