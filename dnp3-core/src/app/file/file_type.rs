// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// File type enumeration used in Group 70 objects
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FileType {
    /// Directory
    Directory,
    /// Simple file type
    File,
    /// Some other value
    Other(u16),
}

impl FileType {
    pub(super) fn new(value: u16) -> Self {
        match value {
            0 => Self::Directory,
            1 => Self::File,
            _ => Self::Other(value),
        }
    }

    pub(super) fn to_u16(self) -> u16 {
        match self {
            FileType::Directory => 0,
            FileType::File => 1,
            FileType::Other(x) => x,
        }
    }
}
