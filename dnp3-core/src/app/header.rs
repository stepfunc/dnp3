// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::fmt::Formatter;
use core::ops::{BitOr, BitOrAssign};

use crate::app::sequence::Sequence;
use crate::app::FunctionCode;

use scursor::*;

/// Control field in the application-layer header
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ControlField {
    /// FIR bit - set if the first fragment in a multi-fragmented response
    pub fir: bool,
    /// FIN bit - set if the final fragment in a multi-fragmented response
    pub fin: bool,
    /// CON bit - set if the fragment is requesting confirmation
    pub con: bool,
    /// UNS bit - set if sequence number is interpreted for unsolicited responses
    pub uns: bool,
    /// sequence number
    pub seq: Sequence,
}

impl core::fmt::Display for ControlField {
    fn fmt(&self, f: &mut Formatter) -> core::fmt::Result {
        write!(
            f,
            "[fir: {} fin: {} con: {} uns: {} seq: {}]",
            self.fir,
            self.fin,
            self.con,
            self.uns,
            self.seq.value()
        )
    }
}

impl ControlField {
    const FIR_MASK: u8 = 0b1000_0000;
    const FIN_MASK: u8 = 0b0100_0000;
    const CON_MASK: u8 = 0b0010_0000;
    const UNS_MASK: u8 = 0b0001_0000;

    pub(crate) fn response(seq: Sequence, fir: bool, fin: bool, con: bool) -> Self {
        Self {
            fir,
            fin,
            con,
            uns: false,
            seq,
        }
    }

    pub(crate) fn request(seq: Sequence) -> Self {
        Self {
            fir: true,
            fin: true,
            con: false,
            uns: false,
            seq,
        }
    }

    pub(crate) fn unsolicited(seq: Sequence) -> Self {
        Self {
            fir: true,
            fin: true,
            con: false,
            uns: true,
            seq,
        }
    }

    pub(crate) fn unsolicited_response(seq: Sequence) -> Self {
        Self {
            fir: true,
            fin: true,
            con: true,
            uns: true,
            seq,
        }
    }

    pub(crate) fn from(x: u8) -> Self {
        Self {
            fir: x & Self::FIR_MASK != 0,
            fin: x & Self::FIN_MASK != 0,
            con: x & Self::CON_MASK != 0,
            uns: x & Self::UNS_MASK != 0,
            seq: Sequence::new(x),
        }
    }

    pub(crate) fn is_fir_and_fin(self) -> bool {
        self.fir && self.fin
    }

    pub(crate) fn to_u8(self) -> u8 {
        let mut x: u8 = 0;
        if self.fir {
            x |= Self::FIR_MASK;
        }
        if self.fin {
            x |= Self::FIN_MASK;
        }
        if self.con {
            x |= Self::CON_MASK;
        }
        if self.uns {
            x |= Self::UNS_MASK;
        }
        x |= self.seq.value();
        x
    }

    pub(crate) fn parse(cursor: &mut ReadCursor) -> Result<Self, ReadError> {
        Ok(Self::from(cursor.read_u8()?))
    }

    pub(crate) fn write(self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        cursor.write_u8(self.to_u8())
    }
}

/// Internal Indications Byte #1
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Iin1 {
    /// underlying value for IIN1
    pub value: u8,
}

/// Internal Indications Byte #2
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Iin2 {
    /// underlying value for IIN2
    pub value: u8,
}

/// Internal Indications (2 bytes)
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Iin {
    /// IIN byte #1
    pub iin1: Iin1,
    /// IIN byte #2
    pub iin2: Iin2,
}

impl Iin1 {
    /// IIN1 struct with only the BROADCAST bit set
    pub const BROADCAST: Iin1 = Iin1::new(0b0000_0001);
    /// IIN1 struct with only the CLASS_1_EVENTS bit set
    pub const CLASS_1_EVENTS: Iin1 = Iin1::new(0b0000_0010);
    /// IIN1 struct with only the CLASS_2_EVENTS bit set
    pub const CLASS_2_EVENTS: Iin1 = Iin1::new(0b0000_0100);
    /// IIN1 struct with only the CLASS_3_EVENTS bit set
    pub const CLASS_3_EVENTS: Iin1 = Iin1::new(0b0000_1000);
    /// IIN1 struct with only the NEED_TIME bit set
    pub const NEED_TIME: Iin1 = Iin1::new(0b0001_0000);
    /// IIN1 struct with only the LOCAL_CONTROL bit set
    pub const LOCAL_CONTROL: Iin1 = Iin1::new(0b0010_0000);
    /// IIN1 struct with only the DEVICE_TROUBLE bit set
    pub const DEVICE_TROUBLE: Iin1 = Iin1::new(0b0100_0000);
    /// IIN1 struct with only the RESTART bit set
    pub const RESTART: Iin1 = Iin1::new(0b1000_0000);

    /// Construct IIN1 from its underlying value
    pub const fn new(value: u8) -> Self {
        Self { value }
    }

    /// Whether any bit in `mask` is set
    fn has(self, mask: Self) -> bool {
        self.value & mask.value != 0
    }

    /// test IIN.1 to see if the BROADCAST bit is set
    pub fn broadcast(self) -> bool {
        self.has(Self::BROADCAST)
    }

    /// test IIN.1 to see if the CLASS_1_EVENTS bit is set
    pub fn class_1_events(self) -> bool {
        self.has(Self::CLASS_1_EVENTS)
    }

    /// test IIN.1 to see if the CLASS_2_EVENTS bit is set
    pub fn class_2_events(self) -> bool {
        self.has(Self::CLASS_2_EVENTS)
    }

    /// test IIN.1 to see if the CLASS_3_EVENTS bit is set
    pub fn class_3_events(self) -> bool {
        self.has(Self::CLASS_3_EVENTS)
    }

    /// test IIN.1 to see if the NEED_TIME bit is set
    pub fn need_time(self) -> bool {
        self.has(Self::NEED_TIME)
    }

    /// test IIN.1 to see if the LOCAL_CONTROL bit is set
    pub fn local_control(self) -> bool {
        self.has(Self::LOCAL_CONTROL)
    }

    /// test IIN.1 to see if the DEVICE_TROUBLE bit is set
    pub fn device_trouble(self) -> bool {
        self.has(Self::DEVICE_TROUBLE)
    }

    /// test IIN.1 to see if the DEVICE_RESTART bit (the `RESTART` constant) is set
    pub fn device_restart(self) -> bool {
        self.has(Self::RESTART)
    }
}

impl Default for Iin1 {
    fn default() -> Self {
        Self::new(0)
    }
}

impl BitOr for Iin1 {
    type Output = Self;

    fn bitor(self, rhs: Iin1) -> Self::Output {
        Self::new(self.value | rhs.value)
    }
}

impl BitOrAssign<Iin1> for Iin1 {
    fn bitor_assign(&mut self, rhs: Iin1) {
        *self = *self | rhs
    }
}

impl Iin2 {
    /// IIN2 struct with only the NO_FUNC_CODE_SUPPORT bit set
    pub const NO_FUNC_CODE_SUPPORT: Iin2 = Iin2::new(0b0000_0001);
    /// IIN2 struct with only the OBJECT_UNKNOWN bit set
    pub const OBJECT_UNKNOWN: Iin2 = Iin2::new(0b0000_0010);
    /// IIN2 struct with only the PARAMETER_ERROR bit set
    pub const PARAMETER_ERROR: Iin2 = Iin2::new(0b0000_0100);
    /// IIN2 struct with only the EVENT_BUFFER_OVERFLOW bit set
    pub const EVENT_BUFFER_OVERFLOW: Iin2 = Iin2::new(0b0000_1000);
    /// IIN2 struct with only the ALREADY_EXECUTING bit set
    pub const ALREADY_EXECUTING: Iin2 = Iin2::new(0b0001_0000);
    /// IIN2 struct with only the CONFIG_CORRUPT bit set
    pub const CONFIG_CORRUPT: Iin2 = Iin2::new(0b0010_0000);
    /// IIN2 with only the bit that's reserved as RESERVED_2 set
    const RESERVED_2: Iin2 = Iin2::new(0b0100_0000);
    /// IIN2 with only the bit that's reserved as RESERVED_1 set
    const RESERVED_1: Iin2 = Iin2::new(0b1000_0000);

    /// Construct IIN2 from its underlying value
    pub const fn new(value: u8) -> Self {
        Self { value }
    }

    /// Whether any bit in `mask` is set
    fn has(self, mask: Self) -> bool {
        self.value & mask.value != 0
    }

    /// test IIN.2 to see if the NO_FUNC_CODE_SUPPORT bit is set
    pub fn no_func_code_support(self) -> bool {
        self.has(Self::NO_FUNC_CODE_SUPPORT)
    }

    /// test IIN.2 to see if the OBJECT_UNKNOWN bit is set
    pub fn object_unknown(self) -> bool {
        self.has(Self::OBJECT_UNKNOWN)
    }

    /// test IIN.2 to see if the PARAMETER_ERROR bit is set
    pub fn parameter_error(self) -> bool {
        self.has(Self::PARAMETER_ERROR)
    }

    /// test IIN.2 to see if the EVENT_BUFFER_OVERFLOW bit is set
    pub fn event_buffer_overflow(self) -> bool {
        self.has(Self::EVENT_BUFFER_OVERFLOW)
    }

    /// test IIN.2 to see if the ALREADY_EXECUTING bit is set
    pub fn already_executing(self) -> bool {
        self.has(Self::ALREADY_EXECUTING)
    }

    /// test IIN.2 to see if the CONFIG_CORRUPT bit is set
    pub fn config_corrupt(self) -> bool {
        self.has(Self::CONFIG_CORRUPT)
    }

    /// test IIN.2 to see if the RESERVED_2 bit is set
    pub fn reserved_2(self) -> bool {
        self.has(Self::RESERVED_2)
    }

    /// test IIN.2 to see if the RESERVED_1 bit is set
    pub fn reserved_1(self) -> bool {
        self.has(Self::RESERVED_1)
    }
}

impl Default for Iin2 {
    fn default() -> Self {
        Self::new(0)
    }
}

impl BitOr for Iin2 {
    type Output = Self;

    fn bitor(self, rhs: Iin2) -> Self::Output {
        Self::new(self.value | rhs.value)
    }
}

impl BitOrAssign<Iin2> for Iin2 {
    fn bitor_assign(&mut self, rhs: Iin2) {
        *self = *self | rhs
    }
}

impl Default for Iin {
    fn default() -> Self {
        Iin::new(Iin1::default(), Iin2::default())
    }
}

impl BitOr for Iin {
    type Output = Iin;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self {
            iin1: self.iin1 | rhs.iin1,
            iin2: self.iin2 | rhs.iin2,
        }
    }
}

impl BitOrAssign for Iin {
    fn bitor_assign(&mut self, rhs: Iin) {
        *self = *self | rhs
    }
}

impl BitOr<Iin1> for Iin {
    type Output = Self;

    fn bitor(self, rhs: Iin1) -> Self::Output {
        Self {
            iin1: self.iin1 | rhs,
            iin2: self.iin2,
        }
    }
}

impl BitOrAssign<Iin1> for Iin {
    fn bitor_assign(&mut self, rhs: Iin1) {
        *self = *self | rhs;
    }
}

impl BitOr<Iin2> for Iin {
    type Output = Self;

    fn bitor(self, rhs: Iin2) -> Self::Output {
        Self {
            iin1: self.iin1,
            iin2: self.iin2 | rhs,
        }
    }
}

impl BitOrAssign<Iin2> for Iin {
    fn bitor_assign(&mut self, rhs: Iin2) {
        *self = *self | rhs;
    }
}

impl core::fmt::Display for Iin1 {
    fn fmt(&self, f: &mut Formatter) -> core::fmt::Result {
        format_bitfield(
            f,
            self.value,
            "iin1",
            [
                "BROADCAST",
                "CLASS_1_EVENTS",
                "CLASS_2_EVENTS",
                "CLASS_3_EVENTS",
                "NEED_TIME",
                "LOCAL_CONTROL",
                "DEVICE_TROUBLE",
                "DEVICE_RESTART",
            ],
        )
    }
}

impl core::fmt::Display for Iin2 {
    fn fmt(&self, f: &mut Formatter) -> core::fmt::Result {
        format_bitfield(
            f,
            self.value,
            "iin2",
            [
                "NO_FUNC_CODE_SUPPORT",
                "OBJECT_UNKNOWN",
                "PARAMETER_ERROR",
                "EVENT_BUFFER_OVERFLOW",
                "ALREADY_EXECUTING",
                "CONFIG_CORRUPT",
                "RESERVED_2",
                "RESERVED_1",
            ],
        )
    }
}

/// Write `name` and the names of the bits set in `value`, from bit 0
fn format_bitfield(
    f: &mut Formatter,
    value: u8,
    name: &'static str,
    names: [&'static str; 8],
) -> core::fmt::Result {
    let mut prev = false;
    write!(f, "{name}: [")?;
    for (bit, name) in (0..8).zip(names) {
        if value & (1 << bit) != 0 {
            if prev {
                f.write_str(", ")?;
            }
            f.write_str(name)?;
            prev = true;
        }
    }

    f.write_str("]")
}

impl Iin {
    /// construct an IIN from `IIN1` and `IIN2`
    pub const fn new(iin1: Iin1, iin2: Iin2) -> Self {
        Self { iin1, iin2 }
    }

    pub(crate) fn parse(cursor: &mut ReadCursor) -> Result<Self, ReadError> {
        Ok(Self {
            iin1: Iin1::new(cursor.read_u8()?),
            iin2: Iin2::new(cursor.read_u8()?),
        })
    }

    /// The IIN2.0, IIN2.1 and IIN2.2 bits, which report a problem with the request
    pub(crate) fn bad_request_errors(self) -> Iin2 {
        let errors = Iin2::NO_FUNC_CODE_SUPPORT | Iin2::OBJECT_UNKNOWN | Iin2::PARAMETER_ERROR;
        Iin2::new(self.iin2.value & errors.value)
    }

    pub(crate) fn has_bad_request_error(self) -> bool {
        self.bad_request_errors().value != 0
    }
}

/// Application-layer header for requests
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RequestHeader {
    /// control field
    pub control: ControlField,
    /// function code
    pub function: FunctionCode,
}

/// The function code of a response
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ResponseFunction {
    /// (solicited) response (0x81)
    Response,
    /// unsolicited response (0x82)
    UnsolicitedResponse,
}

/// Application-layer header for responses
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ResponseHeader {
    /// control field
    pub control: ControlField,
    /// Function code limited to Response or UnsolicitedResponse
    pub function: ResponseFunction,
    /// internal indications field
    pub iin: Iin,
}

impl ResponseFunction {
    /// test if the response function is unsolicited
    pub fn is_unsolicited(self) -> bool {
        match self {
            ResponseFunction::Response => false,
            ResponseFunction::UnsolicitedResponse => true,
        }
    }

    /// the response function for a `FunctionCode`, if it is one
    pub(crate) fn from_function(function: FunctionCode) -> Option<Self> {
        match function {
            FunctionCode::Response => Some(ResponseFunction::Response),
            FunctionCode::UnsolicitedResponse => Some(ResponseFunction::UnsolicitedResponse),
            _ => None,
        }
    }
}

impl From<ResponseFunction> for FunctionCode {
    fn from(from: ResponseFunction) -> Self {
        match from {
            ResponseFunction::Response => FunctionCode::Response,
            ResponseFunction::UnsolicitedResponse => FunctionCode::UnsolicitedResponse,
        }
    }
}

impl RequestHeader {
    pub(crate) fn new(control: ControlField, function: FunctionCode) -> Self {
        Self { control, function }
    }

    pub(crate) fn write(self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        self.control.write(cursor)?;
        self.function.write(cursor)?;
        Ok(())
    }
}

impl ResponseHeader {
    pub(crate) const LENGTH: usize = 4;

    pub(crate) fn new(control: ControlField, function: ResponseFunction, iin: Iin) -> Self {
        Self {
            control,
            function,
            iin,
        }
    }

    /// a solicited response in a single fragment that doesn't ask for confirmation
    pub(crate) fn solicited(seq: Sequence, iin: Iin) -> Self {
        Self::new(
            ControlField::response(seq, true, true, false),
            ResponseFunction::Response,
            iin,
        )
    }

    /// a solicited response that reports IIN2.2 (parameter error)
    pub(crate) fn parameter_error(seq: Sequence) -> Self {
        Self::solicited(seq, Iin::default() | Iin2::PARAMETER_ERROR)
    }

    pub(crate) fn to_bytes(self) -> [u8; Self::LENGTH] {
        [
            self.control.to_u8(),
            FunctionCode::as_u8(self.function.into()),
            self.iin.iin1.value,
            self.iin.iin2.value,
        ]
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn bad_request_errors_are_iin2_bits_0_to_2() {
        for value in 0..=u8::MAX {
            let iin = Iin::new(Iin1::default(), Iin2::new(value));
            let errors = value & 0b0000_0111;
            assert_eq!(iin.bad_request_errors(), Iin2::new(errors), "{value:#04X}");
            assert_eq!(iin.has_bad_request_error(), errors != 0, "{value:#04X}");
        }
    }

    #[test]
    fn bitfield_lists_the_names_of_the_set_bits_from_bit_0() {
        assert_eq!(Iin1::new(0).to_string(), "iin1: []");
        assert_eq!(Iin1::new(0b0100_0000).to_string(), "iin1: [DEVICE_TROUBLE]");
        assert_eq!(
            Iin1::new(0b1000_0101).to_string(),
            "iin1: [BROADCAST, CLASS_2_EVENTS, DEVICE_RESTART]"
        );
        assert_eq!(
            Iin2::new(0xFF).to_string(),
            "iin2: [NO_FUNC_CODE_SUPPORT, OBJECT_UNKNOWN, PARAMETER_ERROR, EVENT_BUFFER_OVERFLOW, \
             ALREADY_EXECUTING, CONFIG_CORRUPT, RESERVED_2, RESERVED_1]"
        );
    }

    type Getter<T> = fn(T) -> bool;

    #[test]
    fn iin1_getters_and_constants_match_their_bits() {
        let bits: [(Getter<Iin1>, Iin1, u8); 8] = [
            (|x| x.broadcast(), Iin1::BROADCAST, 0x01),
            (Iin1::class_1_events, Iin1::CLASS_1_EVENTS, 0x02),
            (Iin1::class_2_events, Iin1::CLASS_2_EVENTS, 0x04),
            (Iin1::class_3_events, Iin1::CLASS_3_EVENTS, 0x08),
            (Iin1::need_time, Iin1::NEED_TIME, 0x10),
            (Iin1::local_control, Iin1::LOCAL_CONTROL, 0x20),
            (Iin1::device_trouble, Iin1::DEVICE_TROUBLE, 0x40),
            (Iin1::device_restart, Iin1::RESTART, 0x80),
        ];

        for (getter, constant, mask) in bits {
            assert_eq!(constant, Iin1::new(mask));
            for value in 0..=u8::MAX {
                assert_eq!(
                    getter(Iin1::new(value)),
                    value & mask != 0,
                    "{value:#04X} {mask:#04X}"
                );
            }
        }
    }

    #[test]
    fn iin2_getters_and_constants_match_their_bits() {
        let bits: [(Getter<Iin2>, Iin2, u8); 8] = [
            (Iin2::no_func_code_support, Iin2::NO_FUNC_CODE_SUPPORT, 0x01),
            (Iin2::object_unknown, Iin2::OBJECT_UNKNOWN, 0x02),
            (Iin2::parameter_error, Iin2::PARAMETER_ERROR, 0x04),
            (
                Iin2::event_buffer_overflow,
                Iin2::EVENT_BUFFER_OVERFLOW,
                0x08,
            ),
            (Iin2::already_executing, Iin2::ALREADY_EXECUTING, 0x10),
            (Iin2::config_corrupt, Iin2::CONFIG_CORRUPT, 0x20),
            (Iin2::reserved_2, Iin2::RESERVED_2, 0x40),
            (Iin2::reserved_1, Iin2::RESERVED_1, 0x80),
        ];

        for (getter, constant, mask) in bits {
            assert_eq!(constant, Iin2::new(mask));
            for value in 0..=u8::MAX {
                assert_eq!(
                    getter(Iin2::new(value)),
                    value & mask != 0,
                    "{value:#04X} {mask:#04X}"
                );
            }
        }
    }
}
