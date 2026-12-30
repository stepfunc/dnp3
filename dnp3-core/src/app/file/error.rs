// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::str::Utf8Error;

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ReadError {
    /// No more data
    #[error("Insufficient bytes to represent file data")]
    NoMoreBytes,
    /// Field has a bad offset in the encoding
    #[error("Expected an offset of {expected} but received {actual} in file data")]
    BadOffset { expected: u16, actual: u16 },
    /// The encoding is bad because it requires that a value overflows the u16 representation
    #[error("An overflow occurred while parsing file data indicating a bad encoding")]
    Overflow,
    /// A string is not UTF8 encoded
    #[error("File data data expected to be a string contains is not UTF-8 encoded: {0}")]
    BadString(Utf8Error),
}

impl From<scursor::ReadError> for ReadError {
    fn from(_: scursor::ReadError) -> Self {
        Self::NoMoreBytes
    }
}

impl From<Utf8Error> for ReadError {
    fn from(value: Utf8Error) -> Self {
        Self::BadString(value)
    }
}
