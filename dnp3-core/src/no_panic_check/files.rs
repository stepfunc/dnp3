// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What a master's file requests take, drawn from the input

use super::app::{PermissionSet, Permissions};
use super::input::Source;
use super::master::{BlockNumber, FileCredentials, FileHandle, OpenMode};

pub(super) fn credentials(source: &mut Source) -> FileCredentials {
    FileCredentials::new(source.string(), source.string())
}

fn permission_set(source: &mut Source) -> PermissionSet {
    PermissionSet {
        execute: source.bool(),
        write: source.bool(),
        read: source.bool(),
    }
}

pub(super) fn permissions(source: &mut Source) -> Permissions {
    Permissions {
        world: permission_set(source),
        group: permission_set(source),
        owner: permission_set(source),
    }
}

pub(super) fn open_mode(source: &mut Source) -> OpenMode {
    match source.u8() % 2 {
        0 => OpenMode::Write,
        _ => OpenMode::Append,
    }
}

pub(super) fn file_handle(source: &mut Source) -> FileHandle {
    FileHandle::new(source.u32())
}

pub(super) fn block_number(source: &mut Source) -> BlockNumber {
    BlockNumber::from_raw(source.u32())
}
