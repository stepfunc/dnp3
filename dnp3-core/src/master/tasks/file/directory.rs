// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::alloc::string::ToString;
use alloc::vec::Vec;
use scursor::ReadCursor;

use crate::app::{Group70Var7, ObjectParseError};
use crate::master::completion::Complete;
use crate::master::file::FileErrorDetail;
use crate::master::{FileError, FileInfo};

/// What a directory read reports to its requester
pub(crate) type DirectoryResult = Result<Vec<FileInfo>, FileError>;

/// The reader of a directory read, which collects the blocks and passes the entries it parses at
/// the end to `done`
pub(crate) struct DirectoryReader<D> {
    data: Vec<u8>,
    done: D,
}

impl<D: Complete<DirectoryResult>> DirectoryReader<D> {
    pub(crate) fn new(done: D) -> Self {
        Self {
            data: Vec::new(),
            done,
        }
    }

    /// Collect a block
    pub(crate) fn append(&mut self, data: &[u8]) {
        self.data.extend(data);
    }

    /// The read ended early with `err`
    pub(crate) fn aborted(self, err: FileError) {
        self.done.complete(Err(err));
    }

    /// The read completed: parse the entries collected
    pub(crate) fn completed(self) {
        /// Read every entry in `data`, passing each one to `each`
        fn read_entries<'a>(
            data: &'a [u8],
            mut each: impl FnMut(Group70Var7<'a>),
        ) -> Result<(), FileErrorDetail> {
            let mut cursor = ReadCursor::new(data);
            while !cursor.is_empty() {
                match Group70Var7::read(&mut cursor) {
                    Ok(x) => each(x),
                    Err(err) => {
                        tracing::warn!("Error reading directory information: {err}");
                        return Err(ObjectParseError::from(err).into());
                    }
                }
            }
            Ok(())
        }

        fn parse(data: &[u8]) -> Result<Vec<FileInfo>, FileErrorDetail> {
            // every entry is read before any is converted, so a rejected directory allocates
            // nothing
            let mut count: usize = 0;
            read_entries(data, |_| count = count.saturating_add(1))?;
            let mut items = Vec::with_capacity(count);
            read_entries(data, |x| items.push(x.into()))?;
            Ok(items)
        }

        // parse the accumulated data

        let res = parse(self.data.as_slice()).map_err(FileError::from);
        self.done.complete(res);
    }
}

impl<'a> From<Group70Var7<'a>> for FileInfo {
    fn from(value: Group70Var7<'a>) -> Self {
        Self {
            name: value.file_name.to_string(),
            file_type: value.file_type,
            size: value.file_size,
            time_created: value.time_of_creation,
            permissions: value.permissions,
        }
    }
}

#[cfg(test)]
mod tests {
    use scursor::WriteCursor;

    use super::*;
    use crate::app::format::free_format::FreeFormat;
    use crate::app::{FileType, PermissionSet, Permissions, Timestamp};
    use crate::master::promise::Promise;

    const ENTRIES: [Group70Var7<'static>; 2] = [
        Group70Var7 {
            file_type: FileType::Directory,
            file_size: 3,
            time_of_creation: Timestamp::new(1),
            permissions: Permissions {
                world: PermissionSet::all(),
                group: PermissionSet::all(),
                owner: PermissionSet::all(),
            },
            request_id: 7,
            file_name: "sub",
        },
        Group70Var7 {
            file_type: FileType::File,
            file_size: 1234,
            time_of_creation: Timestamp::new(0x0102_0304_0506),
            permissions: Permissions {
                world: PermissionSet::all(),
                group: PermissionSet::all(),
                owner: PermissionSet::all(),
            },
            request_id: 0,
            file_name: "f.txt",
        },
    ];

    fn fields(info: &FileInfo) -> (&str, FileType, u32, Timestamp, Permissions) {
        (
            info.name.as_str(),
            info.file_type,
            info.size,
            info.time_created,
            info.permissions,
        )
    }

    #[test]
    fn completes_with_every_entry_of_every_block() {
        let mut buffer = [0; 128];
        let mut cursor = WriteCursor::new(&mut buffer);
        for entry in &ENTRIES {
            entry.write(&mut cursor).unwrap();
        }
        // the second block starts inside the second entry
        let (first, second) = cursor.written().split_at_checked(30).unwrap();

        let (promise, mut rx) = Promise::one_shot();
        let mut reader = DirectoryReader::new(promise);
        reader.append(first);
        reader.append(second);
        reader.completed();

        let entries = rx.try_recv().unwrap().unwrap();
        assert_eq!(
            entries.iter().map(fields).collect::<Vec<_>>(),
            ENTRIES
                .iter()
                .map(|x| (
                    x.file_name,
                    x.file_type,
                    x.file_size,
                    x.time_of_creation,
                    x.permissions
                ))
                .collect::<Vec<_>>()
        );
    }
}
