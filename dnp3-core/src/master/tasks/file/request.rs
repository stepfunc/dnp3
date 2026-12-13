// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::app::format::WriteError;
use crate::app::{
    FileStatus, Group70Var2, Group70Var3, Group70Var4, Group70Var5, Permissions, Timestamp,
};
use crate::master::{AuthKey, BlockNumber, FileCredentials, FileHandle, FileMode};
use alloc::string::String;

pub(crate) struct Filename(pub(crate) String);

// we don't really care what the ID is as we don't support polling for file stuff
// we can just be cute and write Step Function (SF) on the wire.
pub(crate) const REQUEST_ID: u16 = u16::from_le_bytes(*b"SF");

pub(crate) fn write_auth(
    credentials: &FileCredentials,
    writer: &mut HeaderWriter,
) -> Result<(), WriteError> {
    let obj = Group70Var2 {
        auth_key: 0,
        user_name: &credentials.user_name,
        password: &credentials.password,
    };
    writer.write_free_format(&obj)
}

pub(crate) fn write_open(
    file_name: &str,
    auth_key: AuthKey,
    permissions: Permissions,
    file_size: u32,
    mode: FileMode,
    max_block_size: u16,
    writer: &mut HeaderWriter,
) -> Result<(), WriteError> {
    let obj = Group70Var3 {
        time_of_creation: Timestamp::zero(),
        permissions,
        auth_key: auth_key.into(),
        file_size,
        mode,
        max_block_size,
        request_id: REQUEST_ID,
        file_name,
    };
    writer.write_free_format(&obj)
}

/// a READ of `block`, with no data
pub(crate) fn write_read(
    handle: FileHandle,
    block: BlockNumber,
    writer: &mut HeaderWriter,
) -> Result<(), WriteError> {
    let obj = Group70Var5 {
        file_handle: handle.into(),
        block_number: block.wire_value(),
        file_data: &[],
    };
    writer.write_free_format(&obj)
}

pub(crate) fn write_close(handle: FileHandle, writer: &mut HeaderWriter) -> Result<(), WriteError> {
    let obj = Group70Var4 {
        file_handle: handle.into(),
        file_size: 0,
        max_block_size: 0,
        request_id: REQUEST_ID,
        status_code: FileStatus::Success,
        text: b"",
    };
    writer.write_free_format(&obj)
}
