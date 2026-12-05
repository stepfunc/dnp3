// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::link::header::AnyAddress;

mod crc;
pub(crate) mod display;
pub(crate) mod error;
pub(crate) mod format;
mod function;
pub(crate) mod header;
pub(crate) mod layer;
pub(crate) mod parser;
pub(crate) mod reader;

/// The role of a link-layer endpoint, which sets the direction bit it sends and the frames it accepts
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum LinkRole {
    Master,
    /// an outstation, which also accepts frames sent to the self address when `self_address` is enabled
    Outstation {
        self_address: bool,
    },
}

impl LinkRole {
    /// the DIR bit of frames sent by this endpoint
    pub(crate) fn dir_bit(self) -> bool {
        matches!(self, Self::Master)
    }
}

pub(crate) mod constant {
    pub(crate) const START1: u8 = 0x05;
    pub(crate) const START2: u8 = 0x64;

    pub(crate) const MAX_FRAME_PAYLOAD_LENGTH: usize = 250;
    pub(crate) const LINK_HEADER_LENGTH: usize = 10;
    pub(crate) const MAX_LINK_FRAME_LENGTH: usize = 292;
    pub(crate) const MAX_APP_BYTES_PER_FRAME: usize = MAX_FRAME_PAYLOAD_LENGTH - 1;
    pub(crate) const MIN_HEADER_LENGTH_VALUE: u8 = 5;
    pub(crate) const MAX_BLOCK_SIZE: usize = 16;
    pub(crate) const CRC_LENGTH: usize = 2;
    pub(crate) const MAX_BLOCK_SIZE_WITH_CRC: usize = MAX_BLOCK_SIZE + CRC_LENGTH;
}

/// Controls how errors in parsed link-layer frames are handled. This behavior
/// is configurable for physical layers with built-in error correction like TCP
/// as the connection might be through a terminal server.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum LinkErrorMode {
    /// Framing errors are discarded. The link-layer parser is reset on any error, and the
    /// parser begins scanning for 0x0564. This is always the behavior for serial ports.
    Discard,
    /// Framing errors are bubbled up to calling code, closing the session. Suitable for physical
    /// layers that provide error correction like TCP.
    Close,
}

/// Controls how the link-layer parser treats frames that span multiple calls to read of
/// the physical layer.
///
/// UDP is unique in that the specification requires that link layer frames be wholly contained
/// within datagrams, but this can be relaxed by configuration.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LinkReadMode {
    /// Reading from a stream (TCP, serial, etc.) where link-layer frames MAY span separate calls to read
    Stream,
    /// Reading datagrams (UDP) where link-layer frames MAY NOT span separate calls to read
    Datagram,
}

/// How the link layer reads frames: its error mode and its read mode
#[derive(Copy, Clone, Debug)]
pub(crate) struct LinkConfig {
    pub(crate) error_mode: LinkErrorMode,
    pub(crate) read_mode: LinkReadMode,
}

impl LinkConfig {
    pub(crate) const fn stream(error_mode: LinkErrorMode) -> Self {
        Self {
            error_mode,
            read_mode: LinkReadMode::Stream,
        }
    }

    pub(crate) const fn datagram(error_mode: LinkErrorMode) -> Self {
        Self {
            error_mode,
            read_mode: LinkReadMode::Datagram,
        }
    }

    #[cfg(feature = "serial")]
    pub(crate) const fn serial() -> Self {
        Self {
            error_mode: LinkErrorMode::Discard,
            read_mode: LinkReadMode::Stream,
        }
    }

    #[cfg(test)]
    pub(crate) const fn test() -> Self {
        Self {
            error_mode: LinkErrorMode::Close,
            read_mode: LinkReadMode::Stream,
        }
    }
}

/// Represents a validated 16-bit endpoint address for a master or an outstation
/// Certain special addresses are not allowed by the standard to be used
/// as endpoint addresses.
#[derive(Debug, Copy, Clone, PartialEq, PartialOrd, Eq, Ord)]
pub struct EndpointAddress(u16);

/// The specified address is special and may not be used as an EndpointAddress
#[derive(Debug, Copy, Clone, PartialEq, Eq, thiserror::Error)]
#[error("special address ({address}) may not be used as a master or outstation address")]
pub struct SpecialAddressError {
    address: u16,
}

impl SpecialAddressError {
    /// Returns the rejected special address
    pub fn address(&self) -> u16 {
        self.address
    }
}

impl EndpointAddress {
    /// try to construct an EndpointAddress from a raw u16
    pub fn try_new(value: u16) -> Result<Self, SpecialAddressError> {
        value.try_into()
    }

    /// get the raw u16 value of the address
    pub fn raw_value(&self) -> u16 {
        self.0
    }

    pub(crate) const fn raw(address: u16) -> EndpointAddress {
        EndpointAddress(address)
    }

    pub(crate) fn wrap(&self) -> AnyAddress {
        AnyAddress::Endpoint(*self)
    }
}

impl TryFrom<u16> for EndpointAddress {
    type Error = SpecialAddressError;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        match AnyAddress::from(value) {
            AnyAddress::Endpoint(x) => Ok(x),
            AnyAddress::Reserved(_) | AnyAddress::Broadcast(_) | AnyAddress::SelfAddress => {
                Err(SpecialAddressError { address: value })
            }
        }
    }
}

impl std::fmt::Display for EndpointAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Error returned when parsing an [`EndpointAddress`] from a string
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseEndpointAddressError(pub(crate) ParseEndpointAddressErrorKind);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParseEndpointAddressErrorKind {
    ParseInt(core::num::ParseIntError),
    SpecialAddress(SpecialAddressError),
}

impl core::fmt::Display for ParseEndpointAddressError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match &self.0 {
            ParseEndpointAddressErrorKind::ParseInt(err) => core::fmt::Display::fmt(err, f),
            ParseEndpointAddressErrorKind::SpecialAddress(err) => core::fmt::Display::fmt(err, f),
        }
    }
}

impl core::error::Error for ParseEndpointAddressError {}

/// Parses a decimal `u16` and rejects the special DNP3 addresses (`0xFFF0` to `0xFFFF`).
impl core::str::FromStr for EndpointAddress {
    type Err = ParseEndpointAddressError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let value = s.parse::<u16>().map_err(|err| {
            ParseEndpointAddressError(ParseEndpointAddressErrorKind::ParseInt(err))
        })?;
        EndpointAddress::try_new(value).map_err(|err| {
            ParseEndpointAddressError(ParseEndpointAddressErrorKind::SpecialAddress(err))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_error_bounds<T: core::error::Error + Send + Sync + 'static>() {}

    #[test]
    fn parse_endpoint_address_error_implements_error_send_sync_static() {
        assert_error_bounds::<ParseEndpointAddressError>();
        assert_error_bounds::<SpecialAddressError>();
    }

    #[test]
    fn from_str_agrees_with_try_new_and_try_from_for_all_u16_values() {
        for raw in 0u16..=u16::MAX {
            let text = raw.to_string();
            let parsed = text.parse::<EndpointAddress>();
            let from_try_new = EndpointAddress::try_new(raw);
            let from_try_from = EndpointAddress::try_from(raw);

            assert_eq!(from_try_new, from_try_from);

            if raw < 0xFFF0 {
                let expected = EndpointAddress::raw(raw);
                assert_eq!(parsed, Ok(expected));
                assert_eq!(from_try_new, Ok(expected));
            } else {
                let special = SpecialAddressError { address: raw };
                assert_eq!(from_try_new, Err(special));
                let err = parsed.unwrap_err();
                assert_eq!(
                    err.0,
                    ParseEndpointAddressErrorKind::SpecialAddress(special)
                );
                assert_eq!(err.to_string(), special.to_string());
            }
        }
    }

    #[test]
    fn from_str_handles_string_edge_cases() {
        assert_eq!("+1".parse::<EndpointAddress>(), Ok(EndpointAddress::raw(1)));

        for invalid in ["", "-1", "65536", "0x0001", "abc", " 1 "] {
            let expected_int_err = invalid.parse::<u16>().unwrap_err();
            let err = invalid.parse::<EndpointAddress>().unwrap_err();
            assert_eq!(
                err.0,
                ParseEndpointAddressErrorKind::ParseInt(expected_int_err.clone()),
                "input: {invalid:?}"
            );
            assert_eq!(err.to_string(), expected_int_err.to_string());
        }
    }
}

#[cfg(test)]
pub(crate) mod test_data {
    use scursor::WriteCursor;

    use crate::link::constant::{
        CRC_LENGTH, LINK_HEADER_LENGTH, MAX_BLOCK_SIZE_WITH_CRC, MAX_LINK_FRAME_LENGTH,
    };
    use crate::link::format::{format_data_frame, format_header_only, Payload};
    use crate::link::function::Function;
    use crate::link::header::{AnyAddress, ControlField, Header};
    use crate::transport::real::header as transport;
    use crate::transport::real::sequence::Sequence;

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
            0xC0, 0xC3, 0x01, 0x3C, 0x02, 0x06, 0x3C, 0x03, 0x06, 0x3C, 0x04, 0x06, 0x3C, 0x01,
            0x06, 0x9A, 0x12,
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
            0xC0, 0xC3, 0x01, 0x3C, 0x02, 0x06, 0x3C, 0x03, 0x06, 0x3C, 0x04, 0x06, 0x3C, 0x01,
            0x06,
        ],
    };

    pub(crate) const UNCONFIRMED_USER_DATA: TestFrame = TestFrame {
        bytes: &[
            0x05, 0x64, 0x12, 0xC4, 0x01, 0x00, 0x00, 0x04, 0x0E, 0x0B, 0xC0, 0xC5, 0x02, 0x32,
            0x01, 0x07, 0x01, 0xF8, 0xB8, 0x6C, 0xAA, 0xF0, 0x00, 0x98, 0x98,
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
            0xC0, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C,
            0x0D, 0x0E, 0x7F, 0xE6, // block 2
            0x0F, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C,
            0x1D, 0x1E, 0x2C, 0x22, // block 3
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
            0xC0, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C,
            0x0D, 0x0E, 0x0F, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A,
            0x1B, 0x1C, 0x1D, 0x1E, 0x1F, 0x20, 0x21, 0x22,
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
}
