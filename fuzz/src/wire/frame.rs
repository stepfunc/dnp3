// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Link frames: those the harness sends, and the checks on those a core sends

/// The two bytes every frame starts with
pub(crate) const START: [u8; 2] = [0x05, 0x64];
/// The bytes of a frame's header that its header CRC covers: start, length, control,
/// destination and source
const HEADER_LENGTH: usize = 8;
/// The user data bytes of a block that has its own CRC; the last block can be shorter
const BLOCK_LENGTH: usize = 16;
/// What the length field counts besides the user data: control, destination and source
const LENGTH_OVERHEAD: usize = 5;
/// The bytes of a CRC
const CRC_LENGTH: usize = 2;

/// DIR in the control field: set in frames from a master
pub(crate) const DIR: u8 = 0x80;
/// PRM in the control field: set in frames that begin a link transaction
pub(crate) const PRM: u8 = 0x40;
/// FCB in the control field of a primary frame
pub(crate) const FCB: u8 = 0x20;
/// FCV in the control field of a primary frame
pub(crate) const FCV: u8 = 0x10;
/// The function bits of the control field
const FUNCTION: u8 = 0x0F;
/// The primary function UNCONFIRMED_USER_DATA
const UNCONFIRMED_USER_DATA: u8 = 0x04;
/// The control field of UNCONFIRMED_USER_DATA from a master
pub(crate) const MASTER_USER_DATA: u8 = DIR | PRM | UNCONFIRMED_USER_DATA;

/// Append a frame from `source` to `destination` with `control` and the user data `data`, at
/// most 250 bytes
pub(crate) fn encode_frame(
    control: u8,
    destination: u16,
    source: u16,
    data: &[u8],
    out: &mut Vec<u8>,
) {
    let length = u8::try_from(LENGTH_OVERHEAD + data.len()).expect("user data fits in a frame");
    let mut header = Vec::with_capacity(HEADER_LENGTH);
    header.extend_from_slice(&START);
    header.extend_from_slice(&[length, control]);
    header.extend_from_slice(&destination.to_le_bytes());
    header.extend_from_slice(&source.to_le_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(&crc(&header).to_le_bytes());
    for block in data.chunks(BLOCK_LENGTH) {
        out.extend_from_slice(block);
        out.extend_from_slice(&crc(block).to_le_bytes());
    }
}

/// Whether a link parser reading `bytes` could find the start of a frame in them. One that
/// reads bytes without a start byte from the end of a frame ends between frames too, since it
/// skips an invalid frame a byte at a time
pub(crate) fn could_begin_frame(bytes: &[u8]) -> bool {
    bytes.contains(&START[0])
}

/// Whether `bytes` is exactly one frame whose CRCs are correct
pub(crate) fn is_valid_frame(bytes: &[u8]) -> bool {
    let Some((header, rest)) = bytes.split_at_checked(HEADER_LENGTH) else {
        return false;
    };
    let Some((header_crc, mut blocks)) = rest.split_at_checked(CRC_LENGTH) else {
        return false;
    };
    if header[..2] != START || crc(header) != u16::from_le_bytes([header_crc[0], header_crc[1]]) {
        return false;
    }
    let Some(mut remaining) = usize::from(header[2]).checked_sub(LENGTH_OVERHEAD) else {
        return false;
    };
    while remaining > 0 {
        let size = BLOCK_LENGTH.min(remaining);
        let Some((block, rest)) = blocks.split_at_checked(size) else {
            return false;
        };
        let Some((block_crc, rest)) = rest.split_at_checked(CRC_LENGTH) else {
            return false;
        };
        if crc(block) != u16::from_le_bytes([block_crc[0], block_crc[1]]) {
            return false;
        }
        remaining -= size;
        blocks = rest;
    }
    blocks.is_empty()
}

/// A frame a core sent, whose CRCs were correct
pub(crate) struct Frame {
    control: u8,
    pub(crate) destination: u16,
    pub(crate) source: u16,
    pub(crate) data: Vec<u8>,
}

impl Frame {
    /// The frame `bytes` holds, which an outstation sent. ORACLE: `bytes` is exactly one frame,
    /// its CRCs are correct, DIR is clear, and only UNCONFIRMED_USER_DATA carries user data
    pub(crate) fn from_outstation(bytes: &[u8]) -> Self {
        let frame = Self::parse(bytes);
        assert_eq!(
            frame.control & DIR,
            0,
            "DIR set in a frame from an outstation"
        );
        if !frame.is_user_data() {
            assert!(
                frame.data.is_empty(),
                "user data in a frame of control {:#04X}",
                frame.control
            );
        }
        frame
    }

    /// The function bits of the control field
    pub(crate) fn function(&self) -> u8 {
        self.control & FUNCTION
    }

    /// Whether the frame begins a link transaction, rather than replying to one
    pub(crate) fn is_primary(&self) -> bool {
        self.control & PRM != 0
    }

    /// Whether the frame is UNCONFIRMED_USER_DATA, which carries transport segments
    pub(crate) fn is_user_data(&self) -> bool {
        self.control & (PRM | FUNCTION) == PRM | UNCONFIRMED_USER_DATA
    }

    fn parse(bytes: &[u8]) -> Self {
        assert!(
            bytes.len() >= HEADER_LENGTH + CRC_LENGTH,
            "frame shorter than a header"
        );
        let (header, rest) = bytes.split_at(HEADER_LENGTH);
        assert_eq!(
            header[..2],
            START,
            "frame doesn't begin with the start bytes"
        );
        let (header_crc, mut blocks) = rest.split_at(CRC_LENGTH);
        assert_eq!(
            crc(header),
            u16::from_le_bytes([header_crc[0], header_crc[1]]),
            "header CRC"
        );
        let length = usize::from(header[2]);
        assert!(
            length >= LENGTH_OVERHEAD,
            "length {length} shorter than the header it counts"
        );

        let mut data = Vec::with_capacity(length - LENGTH_OVERHEAD);
        while data.len() < length - LENGTH_OVERHEAD {
            let size = BLOCK_LENGTH.min(length - LENGTH_OVERHEAD - data.len());
            assert!(
                blocks.len() >= size + CRC_LENGTH,
                "frame shorter than its length says"
            );
            let (block, rest) = blocks.split_at(size);
            let (block_crc, rest) = rest.split_at(CRC_LENGTH);
            assert_eq!(
                crc(block),
                u16::from_le_bytes([block_crc[0], block_crc[1]]),
                "block CRC"
            );
            data.extend_from_slice(block);
            blocks = rest;
        }
        assert!(
            blocks.is_empty(),
            "bytes after the frame its length describes"
        );

        Self {
            control: header[3],
            destination: u16::from_le_bytes([header[4], header[5]]),
            source: u16::from_le_bytes([header[6], header[7]]),
            data,
        }
    }
}

/// The CRC of a frame's header and of each of its blocks: CRC-16/DNP, reflected polynomial
/// 0xA6BC, initial value 0, inverted
fn crc(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for byte in data {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA6BC
            } else {
                crc >> 1
            };
        }
    }
    !crc
}
