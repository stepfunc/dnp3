// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::parse::free_format::FreeFormatVariation;
use crate::app::parse::parser::ObjectHeader;
use crate::app::{FileStatus, Group70Var4};
use crate::master::error::TaskErrorDetail;
use crate::master::file::FileErrorDetail;
use crate::master::{AuthKey, FileHandle, OpenFile};

pub(super) fn parse_auth_response(header: ObjectHeader) -> Result<AuthKey, FileErrorDetail> {
    let obj = match header {
        ObjectHeader::FreeFormat(FreeFormatVariation::Group70Var2(obj)) => obj,
        _ => {
            tracing::warn!(
                "File AUTHENTICATE response contains unexpected variation: {}",
                header.variation()
            );
            return Err(TaskErrorDetail::UnexpectedResponseHeaders.into());
        }
    };

    if obj.auth_key == 0 {
        tracing::warn!("Outstation returned auth key == 0: no permission to access file");
        return Err(FileErrorDetail::NoPermission);
    }

    Ok(AuthKey::new(obj.auth_key))
}

pub(super) fn parse_open_response(header: ObjectHeader) -> Result<OpenFile, FileErrorDetail> {
    let obj = parse_status_object(header, "OPEN")?;

    if obj.status_code != FileStatus::Success {
        tracing::warn!("Unable to open file (status code == {:?})", obj.status_code);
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

    if obj.file_handle != u32::from(handle) {
        tracing::warn!(
            "File CLOSE response has handle {:#010X}, expected {:#010X}",
            obj.file_handle,
            u32::from(handle)
        );
        return Err(FileErrorDetail::WrongHandle);
    }

    if obj.status_code != FileStatus::Success {
        tracing::warn!(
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
            tracing::warn!(
                "File {function} response contains unexpected variation: {}",
                header.variation()
            );
            Err(TaskErrorDetail::UnexpectedResponseHeaders.into())
        }
    }
}
