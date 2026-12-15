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

/// The primary functions
pub(crate) const RESET_LINK_STATES: u8 = 0x00;
pub(crate) const TEST_LINK_STATES: u8 = 0x02;
pub(crate) const CONFIRMED_USER_DATA: u8 = 0x03;
pub(crate) const UNCONFIRMED_USER_DATA: u8 = 0x04;
pub(crate) const REQUEST_LINK_STATUS: u8 = 0x09;
/// The secondary functions
pub(crate) const ACK: u8 = 0x00;
pub(crate) const NACK: u8 = 0x01;
pub(crate) const LINK_STATUS: u8 = 0x0B;
pub(crate) const NOT_SUPPORTED: u8 = 0x0F;

/// The control field of UNCONFIRMED_USER_DATA from a master
pub(crate) const MASTER_USER_DATA: u8 = DIR | PRM | UNCONFIRMED_USER_DATA;
/// The control field of UNCONFIRMED_USER_DATA from an outstation
pub(crate) const OUTSTATION_USER_DATA: u8 = PRM | UNCONFIRMED_USER_DATA;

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
    walk(bytes, |_| {}).is_ok()
}

/// Walk `bytes` as exactly one frame, checking its length and CRCs and passing the user data
/// of each block to `block`. Returns its header, or what's wrong with it
fn walk<F: FnMut(&[u8])>(bytes: &[u8], mut block: F) -> Result<&[u8], &'static str> {
    let (header, rest) = bytes
        .split_at_checked(HEADER_LENGTH)
        .ok_or("frame shorter than a header")?;
    let (header_crc, mut blocks) = rest
        .split_at_checked(CRC_LENGTH)
        .ok_or("frame shorter than a header")?;
    if header[..2] != START {
        return Err("frame doesn't begin with the start bytes");
    }
    if !crc_matches(header, header_crc) {
        return Err("header CRC");
    }
    let mut remaining = usize::from(header[2])
        .checked_sub(LENGTH_OVERHEAD)
        .ok_or("length shorter than the header it counts")?;
    while remaining > 0 {
        let size = BLOCK_LENGTH.min(remaining);
        let (data, rest) = blocks
            .split_at_checked(size)
            .ok_or("frame shorter than its length says")?;
        let (data_crc, rest) = rest
            .split_at_checked(CRC_LENGTH)
            .ok_or("frame shorter than its length says")?;
        if !crc_matches(data, data_crc) {
            return Err("block CRC");
        }
        block(data);
        remaining -= size;
        blocks = rest;
    }
    if !blocks.is_empty() {
        return Err("bytes after the frame its length describes");
    }
    Ok(header)
}

/// Whether the two bytes `expected` hold the CRC of `data`
fn crc_matches(data: &[u8], expected: &[u8]) -> bool {
    crc(data).to_le_bytes() == expected
}

/// A frame a core sent, whose CRCs were correct
pub(crate) struct Frame {
    control: u8,
    pub(crate) destination: u16,
    pub(crate) source: u16,
    pub(crate) data: Vec<u8>,
}

impl Frame {
    /// The frame `bytes` holds, which a master sent if `from_master`, or else an outstation.
    /// ORACLE: `bytes` is exactly one frame, its CRCs are correct and DIR says who sent it; a
    /// primary frame is UNCONFIRMED_USER_DATA or REQUEST_LINK_STATUS, without FCB or FCV; a
    /// secondary one is an ACK or a LINK_STATUS; and only user data carries user data
    pub(crate) fn from_core(bytes: &[u8], from_master: bool) -> Self {
        let frame = Self::parse(bytes);
        let control = frame.control;
        assert_eq!(control & DIR != 0, from_master, "DIR in {control:#04X}");
        let function = frame.function();
        if frame.is_primary() {
            assert!(
                matches!(function, UNCONFIRMED_USER_DATA | REQUEST_LINK_STATUS),
                "a core sent the primary frame {control:#04X}"
            );
            assert_eq!(control & (FCB | FCV), 0, "FCB or FCV in {control:#04X}");
        } else {
            assert!(
                matches!(function, ACK | LINK_STATUS),
                "a core sent the secondary frame {control:#04X}"
            );
        }
        if !frame.is_user_data() {
            assert!(
                frame.data.is_empty(),
                "user data in a frame of control {control:#04X}"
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
        let mut data = Vec::new();
        let header = match walk(bytes, |x| data.extend_from_slice(x)) {
            Ok(header) => header,
            Err(error) => panic!("{error}"),
        };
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
