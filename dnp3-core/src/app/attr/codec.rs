// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! How attributes are encoded and parsed

use core::fmt::Formatter;
use core::str::Utf8Error;

use scursor::{ReadCursor, ReadError, WriteCursor, WriteError};

use super::*;
use crate::app::format::write::HeaderWriter;
use crate::app::parse::parser::Width;
use crate::app::parse::range::Range;
use crate::app::parse::traits::Index;
use crate::app::{ObjectParseError, QualifierCode, Timestamp, Variation};

impl AttrSet {
    pub(crate) fn from_range(range: Range) -> Result<Self, AttrParseError> {
        let value: u8 = match range.get_start().try_into() {
            Err(_) => {
                return Err(AttrParseError::SetIdNotU8(range.get_start()));
            }
            Ok(x) => x,
        };

        if range.get_count() != 1 {
            return Err(AttrParseError::CountNotOne(range.get_count()));
        }

        Ok(Self::new(value))
    }
}

pub(super) const VISIBLE_STRING: u8 = 1;
pub(super) const UNSIGNED_INT: u8 = 2;
pub(super) const SIGNED_INT: u8 = 3;
pub(super) const FLOATING_POINT: u8 = 4;
pub(super) const OCTET_STRING: u8 = 5;
pub(super) const BIT_STRING: u8 = 6;
pub(super) const DNP3_TIME: u8 = 7;
pub(crate) const ATTR_LIST: u8 = 254;
/// The code of a list whose length is 256 more than its length byte
pub(crate) const EXT_ATTR_LIST: u8 = 255;

impl From<AttrDataType> for u8 {
    fn from(value: AttrDataType) -> Self {
        match value {
            AttrDataType::VisibleString => VISIBLE_STRING,
            AttrDataType::UnsignedInt => UNSIGNED_INT,
            AttrDataType::SignedInt => SIGNED_INT,
            AttrDataType::FloatingPoint => FLOATING_POINT,
            AttrDataType::OctetString => OCTET_STRING,
            AttrDataType::BitString => BIT_STRING,
            AttrDataType::Dnp3Time => DNP3_TIME,
            AttrDataType::AttrList => ATTR_LIST,
        }
    }
}

impl AttrDataType {
    /// The type with this code, and how much longer its value is than its length byte says
    fn get(code: u8) -> Option<(Self, u16)> {
        let data_type = match code {
            VISIBLE_STRING => Self::VisibleString,
            UNSIGNED_INT => Self::UnsignedInt,
            SIGNED_INT => Self::SignedInt,
            FLOATING_POINT => Self::FloatingPoint,
            OCTET_STRING => Self::OctetString,
            BIT_STRING => Self::BitString,
            DNP3_TIME => Self::Dnp3Time,
            ATTR_LIST => Self::AttrList,
            EXT_ATTR_LIST => return Some((Self::AttrList, 256)),
            _ => return None,
        };
        Some((data_type, 0))
    }
}

/// The length of an attribute's value, in bytes, which is more than the 255 it can encode
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("Data length {0} can not be encoded in a device attribute (max = 255)")]
pub(crate) struct AttrTooLong(pub(crate) usize);

pub(crate) enum AttrWriteError {
    /// underlying cursor error
    Cursor,
    /// the value is too long to encode
    TooLong(AttrTooLong),
}

impl From<AttrTooLong> for AttrWriteError {
    fn from(value: AttrTooLong) -> Self {
        AttrWriteError::TooLong(value)
    }
}

impl From<WriteError> for AttrWriteError {
    fn from(_: WriteError) -> Self {
        AttrWriteError::Cursor
    }
}

#[derive(Copy, Clone)]
enum UInt {
    U8(u8),
    U16(u16),
    U32(u32),
}

impl UInt {
    fn new(value: u32) -> Self {
        if let Ok(x) = u8::try_from(value) {
            Self::U8(x)
        } else if let Ok(x) = u16::try_from(value) {
            Self::U16(x)
        } else {
            Self::U32(value)
        }
    }

    fn len(self) -> u8 {
        match self {
            UInt::U8(_) => 1,
            UInt::U16(_) => 2,
            UInt::U32(_) => 4,
        }
    }

    fn write(self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        match self {
            UInt::U8(x) => cursor.write_u8(x),
            UInt::U16(x) => cursor.write_u16_le(x),
            UInt::U32(x) => cursor.write_u32_le(x),
        }
    }
}

#[derive(Copy, Clone)]
enum Int {
    I8(i8),
    I16(i16),
    I32(i32),
}

impl Int {
    fn new(value: i32) -> Self {
        if let Ok(x) = i8::try_from(value) {
            Self::I8(x)
        } else if let Ok(x) = i16::try_from(value) {
            Self::I16(x)
        } else {
            Self::I32(value)
        }
    }

    fn len(self) -> u8 {
        match self {
            Self::I8(_) => 1,
            Self::I16(_) => 2,
            Self::I32(_) => 4,
        }
    }

    fn write(self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        match self {
            Self::I8(x) => cursor.write_u8(x.cast_unsigned()),
            Self::I16(x) => cursor.write_i16_le(x),
            Self::I32(x) => cursor.write_i32_le(x),
        }
    }
}

impl OwnedAttrValue {
    pub(crate) fn write(&self, cursor: &mut WriteCursor) -> Result<(), AttrWriteError> {
        match self {
            OwnedAttrValue::VisibleString(s) => {
                Self::write_bytes(cursor, VISIBLE_STRING, s.as_bytes())
            }
            OwnedAttrValue::UnsignedInt(x) => Self::write_uint(cursor, *x),
            OwnedAttrValue::SignedInt(x) => Self::write_int(cursor, *x),
            OwnedAttrValue::FloatingPoint(x) => Self::write_float(cursor, *x),
            OwnedAttrValue::OctetString(x) => Self::write_bytes(cursor, OCTET_STRING, x.as_slice()),
            OwnedAttrValue::Dnp3Time(x) => Self::write_time(cursor, *x),
            OwnedAttrValue::BitString(x) => Self::write_bytes(cursor, BIT_STRING, x.as_slice()),
        }
    }

    fn write_header(cursor: &mut WriteCursor, code: u8, len: u8) -> Result<(), AttrWriteError> {
        cursor.write_u8(code)?;
        cursor.write_u8(len)?;
        Ok(())
    }

    /// Check that the value can be encoded
    pub(crate) fn check_encodable(&self) -> Result<(), AttrTooLong> {
        let bytes = match self {
            OwnedAttrValue::VisibleString(s) => s.as_bytes(),
            OwnedAttrValue::OctetString(x) | OwnedAttrValue::BitString(x) => x.as_slice(),
            OwnedAttrValue::UnsignedInt(_)
            | OwnedAttrValue::SignedInt(_)
            | OwnedAttrValue::FloatingPoint(_)
            | OwnedAttrValue::Dnp3Time(_) => return Ok(()),
        };
        Self::bytes_len(bytes)?;
        Ok(())
    }

    fn bytes_len(bytes: &[u8]) -> Result<u8, AttrTooLong> {
        bytes.len().try_into().map_err(|_| AttrTooLong(bytes.len()))
    }

    fn write_bytes(cursor: &mut WriteCursor, code: u8, bytes: &[u8]) -> Result<(), AttrWriteError> {
        let len = Self::bytes_len(bytes)?;
        Self::write_header(cursor, code, len)?;
        cursor.write_bytes(bytes)?;
        Ok(())
    }

    fn write_uint(cursor: &mut WriteCursor, x: u32) -> Result<(), AttrWriteError> {
        let x = UInt::new(x);
        Self::write_header(cursor, UNSIGNED_INT, x.len())?;
        x.write(cursor)?;
        Ok(())
    }

    fn write_time(cursor: &mut WriteCursor, x: Timestamp) -> Result<(), AttrWriteError> {
        Self::write_header(cursor, DNP3_TIME, 6)?;
        cursor.write_u48_le(x.raw_value())?;
        Ok(())
    }

    fn write_int(cursor: &mut WriteCursor, x: i32) -> Result<(), AttrWriteError> {
        let x = Int::new(x);
        Self::write_header(cursor, SIGNED_INT, x.len())?;
        x.write(cursor)?;
        Ok(())
    }

    fn write_float(cursor: &mut WriteCursor, x: FloatType) -> Result<(), AttrWriteError> {
        match x {
            FloatType::F32(x) => {
                Self::write_header(cursor, FLOATING_POINT, 4)?;
                cursor.write_f32_le(x)?;
            }
            FloatType::F64(x) => {
                Self::write_header(cursor, FLOATING_POINT, 8)?;
                cursor.write_f64_le(x)?;
            }
        }
        Ok(())
    }
}

impl AttrValue<'_> {
    pub(crate) fn format(&self, f: &mut Formatter) -> core::fmt::Result {
        match self {
            AttrValue::VisibleString(x) => write!(f, "\nvisible string: {x}"),
            AttrValue::UnsignedInt(x) => write!(f, "\nunsigned int: {x}"),
            AttrValue::SignedInt(x) => write!(f, "\nsigned int: {x}"),
            AttrValue::FloatingPoint(x) => match x {
                FloatType::F32(x) => write!(f, "\nfloat32: {x}"),
                FloatType::F64(x) => write!(f, "\nfloat64: {x}"),
            },
            AttrValue::OctetString(x) => write!(f, "\noctet string len == {}", x.len()),
            AttrValue::BitString(x) => write!(f, "\nbit string len == {}", x.len()),
            AttrValue::Dnp3Time(x) => write!(f, "\n{x}"),
            AttrValue::AttrList(list) => {
                for x in list.iter() {
                    write!(
                        f,
                        "\nvariation: {} writeable: {}",
                        x.variation,
                        x.properties.is_writable()
                    )?;
                }
                Ok(())
            }
        }
    }
}

/// Whether the objects of `variation` are attributes
pub(crate) fn is_attribute(variation: Variation) -> bool {
    matches!(variation, Variation::Group0(_))
}

/// Variations that name a request or a list rather than an attribute value: 0, 254 and 255
pub(crate) fn is_reserved_variation(variation: u8) -> bool {
    matches!(
        variation,
        0 | var::ALL_ATTRIBUTES_REQUEST | var::LIST_OF_ATTRIBUTE_VARIATIONS
    )
}

#[expect(clippy::too_many_lines, reason = "one match arm per attribute")]
pub(super) fn get_default_desc(var: u8) -> Option<&'static str> {
    let desc = match var {
        var::CONFIG_ID => "Configuration ID",
        var::CONFIG_VERSION => "Configuration version",
        var::CONFIG_BUILD_DATE => "Configuration build date",
        var::CONFIG_LAST_CHANGE_DATE => "Configuration last change date",
        var::CONFIG_DIGEST => "Configuration digest",
        var::CONFIG_DIGEST_ALGORITHM => "Configuration digest algorithm",
        var::MASTER_RESOURCE_ID => "Master resource ID",
        var::DEVICE_LOCATION_ALTITUDE => "Device location altitude",
        var::DEVICE_LOCATION_LONGITUDE => "Device location longitude",
        var::DEVICE_LOCATION_LATITUDE => "Device location latitude",
        var::USER_ASSIGNED_SECONDARY_OPERATOR_NAME => "User-assigned secondary operator name",
        var::USER_ASSIGNED_PRIMARY_OPERATOR_NAME => "User-assigned primary operator name",
        var::USER_ASSIGNED_SYSTEM_NAME => "User-assigned system name",
        var::SECURE_AUTH_VERSION => "Secure authentication version",
        var::NUM_SECURITY_STAT_PER_ASSOC => "Number of security statistics per association",
        var::USER_SPECIFIC_ATTRIBUTES => "Identification of support for user-specific attributes",
        var::NUM_MASTER_DEFINED_DATA_SET_PROTO => "Number of master-defined data set prototypes",
        var::NUM_OUTSTATION_DEFINED_DATA_SET_PROTO => {
            "Number of outstation-defined data set prototypes"
        }
        var::NUM_MASTER_DEFINED_DATA_SETS => "Number of master-defined data sets",
        var::NUM_OUTSTATION_DEFINED_DATA_SETS => "Number of outstation-defined data sets",
        var::MAX_BINARY_OUTPUT_PER_REQUEST => "Maximum number of binary output objects per request",
        var::LOCAL_TIMING_ACCURACY => "Local timing accuracy",
        var::DURATION_OF_TIME_ACCURACY => "Duration of time accuracy",
        var::SUPPORTS_ANALOG_OUTPUT_EVENTS => "Support for analog output events",
        var::MAX_ANALOG_OUTPUT_INDEX => "Maximum analog output index",
        var::NUM_ANALOG_OUTPUT => "Number of analog outputs",
        var::SUPPORTS_BINARY_OUTPUT_EVENTS => "Support for binary output events",
        var::MAX_BINARY_OUTPUT_INDEX => "Maximum binary output index",
        var::NUM_BINARY_OUTPUT => "Number of binary outputs",
        var::SUPPORTS_FROZEN_COUNTER_EVENTS => "Support for frozen counter events",
        var::SUPPORTS_FROZEN_COUNTERS => "Support for frozen counters",
        var::SUPPORTS_COUNTER_EVENTS => "Support for counter events",
        var::MAX_COUNTER_INDEX => "Maximum counter index",
        var::NUM_COUNTER => "Number of counter points",
        var::SUPPORTS_FROZEN_ANALOG_INPUTS => "Support for frozen analog inputs",
        var::SUPPORTS_ANALOG_INPUT_EVENTS => "Support for analog input events",
        var::MAX_ANALOG_INPUT_INDEX => "Maximum analog input index",
        var::NUM_ANALOG_INPUT => "Number of analog input points",
        var::SUPPORTS_DOUBLE_BIT_BINARY_INPUT_EVENTS => {
            "Support for double-bit binary input events"
        }
        var::MAX_DOUBLE_BIT_BINARY_INPUT_INDEX => "Maximum double-bit binary input index",
        var::NUM_DOUBLE_BIT_BINARY_INPUT => "Number of double-bit binary input points",
        var::SUPPORTS_BINARY_INPUT_EVENTS => "Support for binary input events",
        var::MAX_BINARY_INPUT_INDEX => "Maximum binary input index",
        var::NUM_BINARY_INPUT => "Number of binary input points",
        var::MAX_TX_FRAGMENT_SIZE => "Maximum transmit fragment size",
        var::MAX_RX_FRAGMENT_SIZE => "Maximum receive fragment size",
        var::DEVICE_MANUFACTURER_SOFTWARE_VERSION => "Device manufacturer's software version",
        var::DEVICE_MANUFACTURER_HARDWARE_VERSION => "Device manufacturer's hardware version",
        var::USER_ASSIGNED_OWNER_NAME => "User-assigned owner name",
        var::USER_ASSIGNED_LOCATION => "User-assigned location name",
        var::USER_ASSIGNED_ID => "User-assigned ID code/number",
        var::USER_ASSIGNED_DEVICE_NAME => "User-assigned device name",
        var::DEVICE_SERIAL_NUMBER => "Device serial number",
        var::DEVICE_SUBSET_AND_CONFORMANCE => "DNP3 subset and conformance",
        var::PRODUCT_NAME_AND_MODEL => "Device manufacturer's product name and model",
        var::DEVICE_MANUFACTURER_NAME => "Device manufacturer's name",
        var::LIST_OF_ATTRIBUTE_VARIATIONS => "List of attribute variations",
        _ => return None,
    };
    Some(desc)
}

impl<'a> Attribute<'a> {
    pub(crate) fn format(&self, f: &mut Formatter) -> core::fmt::Result {
        match self.set {
            AttrSet::Default => {
                // lookup description
                let desc = get_default_desc(self.variation).unwrap_or("Unknown");
                write!(f, "\nDefault set - variation {} - {desc}", self.variation)?;
            }
            AttrSet::Private(x) => {
                write!(f, "\nPrivate set ({x}) - variation {}", self.variation)?;
            }
        }
        self.value.format(f)
    }
}

/// The attributes of one header, all of one variation: one for each set of the header's range, or
/// each after the index of its set
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct AttrSequence<'a> {
    variation: u8,
    sets: Sets,
    bytes: &'a [u8],
}

/// How a header names the set of each attribute
#[derive(Copy, Clone, Debug, PartialEq)]
enum Sets {
    /// by a range, of which this is the next set
    Range(u16),
    /// by an index of this width before each attribute
    Prefix(Width),
}

/// The attributes of a sequence, which ends with its bytes
pub(crate) struct AttrIterator<'a> {
    variation: u8,
    sets: Sets,
    cursor: ReadCursor<'a>,
}

impl<'a> AttrSequence<'a> {
    /// The variation of the header's attributes
    pub(crate) fn variation(&self) -> Variation {
        Variation::Group0(self.variation)
    }

    pub(crate) fn parse_from_range(
        variation: u8,
        range: Range,
        cursor: &mut ReadCursor<'a>,
    ) -> Result<Self, ObjectParseError> {
        let sets = Sets::Range(range.get_start());
        Self::parse(variation, sets, range.get_count(), cursor)
    }

    pub(crate) fn parse_prefixed<I: Index>(
        variation: u8,
        count: u16,
        cursor: &mut ReadCursor<'a>,
    ) -> Result<Self, ObjectParseError> {
        Self::parse(variation, Sets::Prefix(I::WIDTH), count.into(), cursor)
    }

    /// Parse every attribute, so that a malformed one fails the header and iterating the
    /// sequence, which parses the same bytes again, can't fail
    fn parse(
        variation: u8,
        sets: Sets,
        count: usize,
        cursor: &mut ReadCursor<'a>,
    ) -> Result<Self, ObjectParseError> {
        let mut attrs = AttrIterator {
            variation,
            sets,
            cursor: *cursor,
        };
        for _ in 0..count {
            attrs.parse_one()?;
        }
        let len = cursor
            .remaining()
            .checked_sub(attrs.cursor.remaining())
            .ok_or(ObjectParseError::InsufficientBytes)?;
        Ok(Self {
            variation,
            sets,
            bytes: cursor.read_bytes(len)?,
        })
    }

    pub(crate) fn iter(&self) -> AttrIterator<'a> {
        AttrIterator {
            variation: self.variation,
            sets: self.sets,
            cursor: ReadCursor::new(self.bytes),
        }
    }

    pub(crate) fn format(&self, f: &mut Formatter) -> core::fmt::Result {
        self.iter().try_for_each(|attr| attr.format(f))
    }
}

impl<'a> AttrIterator<'a> {
    fn parse_one(&mut self) -> Result<Attribute<'a>, ObjectParseError> {
        let set = match &mut self.sets {
            Sets::Range(next) => {
                let set = *next;
                *next = next.saturating_add(1);
                set
            }
            Sets::Prefix(width) => width.read(&mut self.cursor)?,
        };
        let set = u8::try_from(set).map_err(|_| AttrParseError::SetIdNotU8(set))?;
        let value = AttrValue::parse(&mut self.cursor)?;
        Ok(Attribute {
            set: AttrSet::new(set),
            variation: self.variation,
            value,
        })
    }
}

impl<'a> Iterator for AttrIterator<'a> {
    type Item = Attribute<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        // validation left the bytes of exactly the sequence's attributes
        if self.cursor.is_empty() {
            return None;
        }
        self.parse_one().ok()
    }
}

/// Possible errors when parsing device attributes
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AttrParseError {
    /// End of buffer
    #[error("attr read error")]
    ReadError,
    /// Unknown data type code
    #[error("Unknown attribute data type: {0}")]
    UnknownDataType(u8),
    /// Only 1, 2, and 4 byte lengths are supported
    #[error("Unsupported attribute integer length: {0}")]
    BadIntegerLength(u8),
    /// Only 4 and 8 byte floats are supported
    #[error("Bad attribute floating point length: {0}")]
    BadFloatLength(u8),
    /// Time length must be 6
    #[error("Time attribute length {0} != 6")]
    BadTimeLength(u8),
    /// Attribute lists must be even in length (2*N) where N is number of pairs
    #[error("Attribute list has non-even length: {0}")]
    BadAttrListLength(u16),
    /// Visible string is not UTF-8. The DNP3 standard doesn't really define what "visible" means
    /// but this handles ASCII and is more flexible for non-english users.
    #[error("Attribute visible string is not UTF8: {0}")]
    BadVisibleString(Utf8Error),
    /// Set identifier is not u8
    #[error("Attribute range or prefix is not [0,255] - value: {0}")]
    SetIdNotU8(u16),
    /// Count != 1
    #[error("Attribute count {0} != 1")]
    CountNotOne(usize),
}

impl From<ReadError> for AttrParseError {
    fn from(_: ReadError) -> Self {
        Self::ReadError
    }
}

impl From<Utf8Error> for AttrParseError {
    fn from(value: Utf8Error) -> Self {
        Self::BadVisibleString(value)
    }
}

impl<'a> AttrValue<'a> {
    /// Parse a device attribute (code, length, and payload)
    pub(crate) fn parse(cursor: &mut ReadCursor<'a>) -> Result<Self, AttrParseError> {
        let code = cursor.read_u8()?;
        let Some((data_type, extra)) = AttrDataType::get(code) else {
            return Err(AttrParseError::UnknownDataType(code));
        };

        // the raw length
        let len = cursor.read_u8()?;

        let attr = match data_type {
            AttrDataType::VisibleString => {
                Self::VisibleString(Self::parse_visible_string(cursor, len)?)
            }
            AttrDataType::UnsignedInt => Self::UnsignedInt(Self::parse_unsigned_int(cursor, len)?),
            AttrDataType::SignedInt => Self::SignedInt(Self::parse_signed_int(cursor, len)?),
            AttrDataType::FloatingPoint => {
                Self::FloatingPoint(Self::parse_floating_point(cursor, len)?)
            }
            AttrDataType::OctetString => Self::OctetString(cursor.read_bytes(len.into())?),
            AttrDataType::BitString => Self::BitString(cursor.read_bytes(len.into())?),
            AttrDataType::Dnp3Time => {
                if len != 6 {
                    return Err(AttrParseError::BadTimeLength(len));
                }
                Self::Dnp3Time(Timestamp::new(cursor.read_u48_le()?))
            }
            AttrDataType::AttrList => {
                let len = u16::from(len).saturating_add(extra);
                Self::AttrList(Self::parse_attr_list(cursor, len)?)
            }
        };

        Ok(attr)
    }

    fn parse_visible_string(
        cursor: &mut ReadCursor<'a>,
        len: u8,
    ) -> Result<&'a str, AttrParseError> {
        let data = cursor.read_bytes(len.into())?;
        let value = core::str::from_utf8(data)?;
        Ok(value)
    }

    fn parse_unsigned_int(cursor: &mut ReadCursor<'a>, len: u8) -> Result<u32, AttrParseError> {
        match len {
            1 => Ok(cursor.read_u8()?.into()),
            2 => Ok(cursor.read_u16_le()?.into()),
            4 => Ok(cursor.read_u32_le()?),
            _ => Err(AttrParseError::BadIntegerLength(len)),
        }
    }

    fn parse_signed_int(cursor: &mut ReadCursor<'a>, len: u8) -> Result<i32, AttrParseError> {
        match len {
            1 => Ok(cursor.read_u8()?.cast_signed().into()),
            2 => Ok(cursor.read_i16_le()?.into()),
            4 => Ok(cursor.read_i32_le()?),
            _ => Err(AttrParseError::BadIntegerLength(len)),
        }
    }

    fn parse_floating_point(
        cursor: &mut ReadCursor<'a>,
        len: u8,
    ) -> Result<FloatType, AttrParseError> {
        match len {
            4 => Ok(FloatType::F32(cursor.read_f32_le()?)),
            8 => Ok(FloatType::F64(cursor.read_f64_le()?)),
            _ => Err(AttrParseError::BadFloatLength(len)),
        }
    }

    fn parse_attr_list(
        cursor: &mut ReadCursor<'a>,
        len: u16,
    ) -> Result<VariationList<'a>, AttrParseError> {
        if !len.is_multiple_of(2) {
            return Err(AttrParseError::BadAttrListLength(len));
        }

        let data = cursor.read_bytes(len.into())?;

        Ok(VariationList { data })
    }
}

impl HeaderWriter<'_, '_> {
    pub(crate) fn write_attribute(&mut self, attr: &OwnedAttribute) -> Result<(), AttrWriteError> {
        let variation = Variation::Group0(attr.variation);
        variation.write(self.cursor)?;
        QualifierCode::Range8.write(self.cursor)?;
        let start_stop: u8 = attr.set.value();
        self.cursor.write_u8(start_stop)?;
        self.cursor.write_u8(start_stop)?;
        attr.value.write(self.cursor)?;
        Ok(())
    }
}
