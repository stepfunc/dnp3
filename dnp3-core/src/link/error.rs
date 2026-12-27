// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::util::BadWrite;

/// Errors that should never occur, but are preferable to functions that could panic. If one ever
/// happens, it indicates a bug in the library itself
#[derive(Copy, Clone, PartialEq, Eq, Debug, thiserror::Error)]
pub(crate) enum LogicError {
    /// A read was out of bounds
    #[error("read operation was out-of-bounds")]
    Read,
    /// A write was out of bounds
    #[error("writer operation was out-of-bounds")]
    Write,
    /// A size was out of bounds
    #[error("size was out-of-bounds")]
    Size,
}

/// Errors that can occur when parsing a link-layer frame. What happens next depends on the
/// [`LinkErrorMode`](crate::link::LinkErrorMode): with `Close`, these errors percolate up to the
/// main master/outstation task and close the communication session; with `Discard`, the bad data
/// is discarded. Serial and UDP always discard.
#[derive(Copy, Clone, PartialEq, Eq, Debug, thiserror::Error)]
pub(crate) enum FrameError {
    /// The first start byte wasn't 0x05
    #[error("bad frame start1: {0} != 0x05")]
    UnexpectedStart1(u8),
    /// The second start byte wasn't 0x64
    #[error("bad frame start2: {0} != 0x64")]
    UnexpectedStart2(u8),
    /// The length field was less than the minimum of 5
    #[error("bad frame length: {0}")]
    BadLength(u8),
    /// The CRC of the frame header didn't match
    #[error("bad CRC value in frame header")]
    BadHeaderCrc,
    /// The CRC of a block of the frame payload didn't match
    #[error("bad CRC value in frame payload")]
    BadBodyCrc,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug, thiserror::Error)]
#[error(transparent)]
pub(crate) enum ParseError {
    BadFrame(FrameError),
    BadLogic(LogicError),
}

/// A link-layer failure that ends a session: a malformed frame with
/// [`LinkErrorMode::Close`](crate::link::LinkErrorMode::Close), or a bug in the library
#[derive(Copy, Clone, PartialEq, Eq, Debug, thiserror::Error)]
#[error(transparent)]
pub struct LinkFault {
    kind: ParseError,
}

impl LinkFault {
    /// What failed: a malformed frame, or the library itself
    pub(crate) fn cause(self) -> ParseError {
        self.kind
    }
}

impl From<ParseError> for LinkFault {
    fn from(kind: ParseError) -> Self {
        Self { kind }
    }
}

impl From<FrameError> for LinkFault {
    fn from(err: FrameError) -> Self {
        ParseError::BadFrame(err).into()
    }
}

impl From<LogicError> for LinkFault {
    fn from(err: LogicError) -> Self {
        ParseError::BadLogic(err).into()
    }
}

impl From<BadWrite> for LinkFault {
    fn from(_: BadWrite) -> Self {
        LogicError::Write.into()
    }
}
