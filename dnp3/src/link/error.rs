// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::util::BadWrite;

/// Errors that should never occur, but are preferable to functions that could panic. If one ever
/// happens, it indicates a bug in the library itself
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum LogicError {
    /// A read was out of bounds
    Read,
    /// A write was out of bounds
    Write,
    /// A size was out of bounds
    Size,
}

/// Errors that can occur when parsing a link-layer frame. What happens next depends on the
/// [`LinkErrorMode`](crate::link::LinkErrorMode): with `Close`, these errors percolate up to the
/// main master/outstation task and close the communication session; with `Discard`, the bad data
/// is discarded. Serial and UDP always discard.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum FrameError {
    /// The first start byte wasn't 0x05
    UnexpectedStart1(u8),
    /// The second start byte wasn't 0x64
    UnexpectedStart2(u8),
    /// The length field was less than the minimum of 5
    BadLength(u8),
    /// The CRC of the frame header didn't match
    BadHeaderCrc,
    /// The CRC of a block of the frame payload didn't match
    BadBodyCrc,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum ParseError {
    BadFrame(FrameError),
    BadLogic(LogicError),
}

/// A link-layer failure that ends a session: a malformed frame with
/// [`LinkErrorMode::Close`](crate::link::LinkErrorMode::Close), or a bug in the library
///
/// Opaque, so that new causes are additive.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) struct LinkFault {
    kind: ParseError,
}

impl std::fmt::Display for LinkFault {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.kind {
            ParseError::BadFrame(err) => write!(f, "{err}"),
            ParseError::BadLogic(err) => write!(f, "{err}"),
        }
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

impl From<scursor::WriteError> for LinkFault {
    fn from(_: scursor::WriteError) -> Self {
        LogicError::Write.into()
    }
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            FrameError::BadBodyCrc => f.write_str("bad CRC value in frame payload"),
            FrameError::BadLength(x) => write!(f, "bad frame length: {x}"),
            FrameError::BadHeaderCrc => f.write_str("bad CRC value in frame header"),
            FrameError::UnexpectedStart1(x) => write!(f, "bad frame start1: {x} != 0x05"),
            FrameError::UnexpectedStart2(x) => write!(f, "bad frame start2: {x} != 0x64"),
        }
    }
}

impl std::fmt::Display for LogicError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            LogicError::Read => f.write_str("read operation was out-of-bounds"),
            LogicError::Size => f.write_str("size was out-of-bounds"),
            LogicError::Write => f.write_str("writer operation was out-of-bounds"),
        }
    }
}
