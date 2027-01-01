// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use scursor::WriteCursor;

use crate::link::EndpointAddress;
use crate::link::constant::{
    CRC_LENGTH, LINK_HEADER_LENGTH, MAX_BLOCK_SIZE_WITH_CRC, MAX_LINK_FRAME_LENGTH,
};
use crate::link::format::{Payload, format_data_frame, format_header_only};
use crate::link::function::Function;
use crate::link::header::{AnyAddress, ControlField, Header};
use crate::link::layer::Local;
use crate::transport::header as transport;
use crate::transport::sequence::Sequence;

pub(crate) struct TestFrame {
    pub(crate) bytes: &'static [u8],
    pub(crate) header: Header,
    pub(crate) payload: &'static [u8],
}

pub(crate) const RESET_LINK: TestFrame = TestFrame {
    bytes: &[0x05, 0x64, 0x05, 0xC0, 0x01, 0x00, 0x00, 0x04, 0xE9, 0x21],
    header: Header {
        control: ControlField {
            func: Function::PriResetLinkStates,
            master: true,
            fcb: false,
            fcv: false,
        },
        destination: AnyAddress::from(1),
        source: AnyAddress::from(1024),
    },
    payload: &[],
};

pub(crate) const ACK: TestFrame = TestFrame {
    bytes: &[0x05, 0x64, 0x05, 0x00, 0x00, 0x04, 0x01, 0x00, 0x19, 0xA6],
    header: Header {
        control: ControlField {
            func: Function::SecAck,
            master: false,
            fcb: false,
            fcv: false,
        },
        destination: AnyAddress::from(1024),
        source: AnyAddress::from(1),
    },
    payload: &[],
};

pub(crate) const CONFIRM_USER_DATA: TestFrame = TestFrame {
    bytes: &[
        // header
        0x05, 0x64, 0x14, 0xF3, 0x01, 0x00, 0x00, 0x04, 0x0A, 0x3B, // body
        0xC0, 0xC3, 0x01, 0x3C, 0x02, 0x06, 0x3C, 0x03, 0x06, 0x3C, 0x04, 0x06, 0x3C, 0x01, 0x06,
        0x9A, 0x12,
    ],
    header: Header {
        control: ControlField {
            func: Function::PriConfirmedUserData,
            master: true,
            fcb: true,
            fcv: true,
        },
        destination: AnyAddress::from(1),
        source: AnyAddress::from(1024),
    },
    payload: &[
        0xC0, 0xC3, 0x01, 0x3C, 0x02, 0x06, 0x3C, 0x03, 0x06, 0x3C, 0x04, 0x06, 0x3C, 0x01, 0x06,
    ],
};

pub(crate) const UNCONFIRMED_USER_DATA: TestFrame = TestFrame {
    bytes: &[
        0x05, 0x64, 0x12, 0xC4, 0x01, 0x00, 0x00, 0x04, 0x0E, 0x0B, 0xC0, 0xC5, 0x02, 0x32, 0x01,
        0x07, 0x01, 0xF8, 0xB8, 0x6C, 0xAA, 0xF0, 0x00, 0x98, 0x98,
    ],
    header: Header {
        control: ControlField {
            func: Function::PriUnconfirmedUserData,
            master: true,
            fcb: false,
            fcv: false,
        },
        destination: AnyAddress::from(1),
        source: AnyAddress::from(1024),
    },
    payload: &[
        0xC0, 0xC5, 0x02, 0x32, 0x01, 0x07, 0x01, 0xF8, 0xB8, 0x6C, 0xAA, 0xF0, 0x00,
    ],
};
/// unconfirmed user data whose 36 payload bytes span three CRC blocks (16, 16, 4)
pub(crate) const MULTI_BLOCK_USER_DATA: TestFrame = TestFrame {
    bytes: &[
        // header
        0x05, 0x64, 0x29, 0xC4, 0x00, 0x04, 0x01, 0x00, 0xFF, 0x5D, // block 1
        0xC0, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D,
        0x0E, 0x7F, 0xE6, // block 2
        0x0F, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D,
        0x1E, 0x2C, 0x22, // block 3
        0x1F, 0x20, 0x21, 0x22, 0x62, 0x86,
    ],
    header: Header {
        control: ControlField {
            func: Function::PriUnconfirmedUserData,
            master: true,
            fcb: false,
            fcv: false,
        },
        destination: AnyAddress::from(1024),
        source: AnyAddress::from(1),
    },
    payload: &[
        0xC0, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D,
        0x0E, 0x0F, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C,
        0x1D, 0x1E, 0x1F, 0x20, 0x21, 0x22,
    ],
};

/// A frame with no user data
pub(crate) fn header_only(header: Header) -> Vec<u8> {
    let mut buffer = [0; MAX_LINK_FRAME_LENGTH];
    let mut cursor = WriteCursor::new(&mut buffer);
    format_header_only(header, &mut cursor)
        .unwrap()
        .frame
        .to_vec()
}

/// A data frame carrying one transport segment
pub(crate) fn data_frame(header: Header, segment: transport::Header, data: &[u8]) -> Vec<u8> {
    let mut buffer = [0; MAX_LINK_FRAME_LENGTH];
    let mut cursor = WriteCursor::new(&mut buffer);
    format_data_frame(header, Payload::new(segment.to_u8(), data), &mut cursor)
        .unwrap()
        .frame
        .to_vec()
}

/// The transport header of a segment
pub(crate) fn segment(fir: bool, fin: bool, seq: u8) -> transport::Header {
    transport::Header::new(fin, fir, Sequence::new(seq))
}

/// The transport header and the data of the segment a data frame carries, without the link
/// header and the CRCs, or `None` for a frame without data
pub(crate) fn user_data(frame: &[u8]) -> Option<(transport::Header, Vec<u8>)> {
    let body = frame.get(LINK_HEADER_LENGTH..)?;
    let mut data = crate::util::chunks::<_, MAX_BLOCK_SIZE_WITH_CRC>(body)
        .flat_map(|block| &block[..block.len().saturating_sub(CRC_LENGTH)])
        .copied();
    let header = transport::Header::from_u8(data.next()?);
    Some((header, data.collect()))
}

impl Local {
    /// `address`, which doesn't answer the self address
    pub(crate) fn new(address: EndpointAddress) -> Self {
        Self {
            address,
            self_address: false,
        }
    }
}
