// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use scursor::{ReadCursor, WriteCursor};

use super::*;
use crate::app::Timestamp;
use crate::master::BadAttribute;
use crate::master::error::BadEncoding;

#[test]
fn each_value_reports_its_data_type() {
    let owned = [
        (
            OwnedAttrValue::VisibleString("a".to_string()),
            AttrDataType::VisibleString,
        ),
        (OwnedAttrValue::UnsignedInt(1), AttrDataType::UnsignedInt),
        (OwnedAttrValue::SignedInt(-1), AttrDataType::SignedInt),
        (
            OwnedAttrValue::FloatingPoint(FloatType::F32(1.0)),
            AttrDataType::FloatingPoint,
        ),
        (
            OwnedAttrValue::OctetString(vec![1]),
            AttrDataType::OctetString,
        ),
        (
            OwnedAttrValue::Dnp3Time(Timestamp::new(1)),
            AttrDataType::Dnp3Time,
        ),
        (OwnedAttrValue::BitString(vec![1]), AttrDataType::BitString),
    ];

    for (value, data_type) in owned {
        assert_eq!(value.data_type(), data_type);
        assert_eq!(value.view().data_type(), data_type);
        assert_eq!(
            value.view().expect_attr_list().err(),
            Some(TypeError::new(AttrDataType::AttrList, data_type))
        );
    }

    let list = AttrValue::AttrList(VariationList { data: &[] });
    assert_eq!(list.data_type(), AttrDataType::AttrList);
    assert_eq!(
        list.expect_uint().err(),
        Some(TypeError::new(
            AttrDataType::UnsignedInt,
            AttrDataType::AttrList
        ))
    );
}

#[test]
fn parses_visible_string() {
    let vis_str: &[u8] = &[VISIBLE_STRING, 0x05, b'H', b'E', b'L', b'L', b'O'];
    let mut cursor = ReadCursor::new(vis_str);
    let attr = AttrValue::parse(&mut cursor).unwrap();
    assert_eq!(attr, AttrValue::VisibleString("HELLO"));
    assert!(cursor.is_empty());
}

#[test]
fn parses_integers_of_each_width_little_endian() {
    // distinct bytes in each multibyte value pin the byte order
    let cases: &[(&[u8], AttrValue)] = &[
        (&[UNSIGNED_INT, 0x01, 0x2A], AttrValue::UnsignedInt(0x2A)),
        (
            &[UNSIGNED_INT, 0x02, 0x34, 0x12],
            AttrValue::UnsignedInt(0x1234),
        ),
        (
            &[UNSIGNED_INT, 0x04, 0x78, 0x56, 0x34, 0x12],
            AttrValue::UnsignedInt(0x1234_5678),
        ),
        (&[SIGNED_INT, 0x01, 0xFF], AttrValue::SignedInt(-1)),
        (&[SIGNED_INT, 0x01, 0x80], AttrValue::SignedInt(-128)),
        (&[SIGNED_INT, 0x01, 0x7F], AttrValue::SignedInt(127)),
        (&[SIGNED_INT, 0x02, 0xFF, 0xFF], AttrValue::SignedInt(-1)),
        (
            &[SIGNED_INT, 0x02, 0x00, 0x80],
            AttrValue::SignedInt(-32768),
        ),
        (
            &[SIGNED_INT, 0x02, 0xCC, 0xED],
            AttrValue::SignedInt(-0x1234),
        ),
        (
            &[SIGNED_INT, 0x04, 0xFF, 0xFF, 0xFF, 0xFF],
            AttrValue::SignedInt(-1),
        ),
        (
            &[SIGNED_INT, 0x04, 0x00, 0x00, 0x00, 0x80],
            AttrValue::SignedInt(i32::MIN),
        ),
        (
            &[SIGNED_INT, 0x04, 0x88, 0xA9, 0xCB, 0xED],
            AttrValue::SignedInt(-0x1234_5678),
        ),
    ];
    for (bytes, expected) in cases {
        let mut cursor = ReadCursor::new(bytes);
        assert_eq!(AttrValue::parse(&mut cursor), Ok(*expected), "{bytes:02X?}");
        assert!(cursor.is_empty());
    }
}

#[test]
fn integers_support_only_lengths_one_two_and_four() {
    // other lengths are rejected, even with enough payload bytes
    let payload = [0u8; 255];
    for data_type in [UNSIGNED_INT, SIGNED_INT] {
        for len in 0..=u8::MAX {
            let mut input = vec![data_type, len];
            input.extend_from_slice(&payload[..usize::from(len)]);
            let mut cursor = ReadCursor::new(&input);
            let result = AttrValue::parse(&mut cursor);
            match (data_type, len) {
                (UNSIGNED_INT, 1 | 2 | 4) => assert_eq!(result, Ok(AttrValue::UnsignedInt(0))),
                (SIGNED_INT, 1 | 2 | 4) => assert_eq!(result, Ok(AttrValue::SignedInt(0))),
                _ => assert_eq!(
                    result,
                    Err(AttrParseError::BadIntegerLength(len)),
                    "type {data_type} length {len}"
                ),
            }
        }
        // a non-zero payload is rejected the same way
        let input = [data_type, 0x03, 42, 00, 00];
        let mut cursor = ReadCursor::new(&input);
        assert_eq!(
            AttrValue::parse(&mut cursor),
            Err(AttrParseError::BadIntegerLength(3))
        );
    }
}

#[test]
fn parses_attr_list() {
    let mut cursor = ReadCursor::new(&[ATTR_LIST, 0x06, 20, 00, 21, 1, 22, 2]);
    let parsed_list: Vec<AttrItem> = match AttrValue::parse(&mut cursor).unwrap() {
        AttrValue::AttrList(x) => x.iter().collect(),
        _ => panic!("expected an attribute list"),
    };
    assert_eq!(
        &parsed_list,
        &[
            AttrItem {
                variation: 20,
                properties: AttrProp::default(),
            },
            AttrItem {
                variation: 21,
                properties: AttrProp::writable(),
            },
            AttrItem {
                variation: 22,
                properties: AttrProp::default(),
            },
        ]
    );
}

#[test]
fn parses_extended_attr_list() {
    let items: Vec<AttrItem> = (0..200u8)
        .map(|variation| AttrItem {
            variation,
            properties: AttrProp::new(variation % 2),
        })
        .collect();

    // the extended length is the length byte + 256
    let mut bytes = vec![EXT_ATTR_LIST, 0x90];
    for item in &items {
        bytes.push(item.variation);
        bytes.push(item.properties.to_u8());
    }
    assert_eq!(bytes.len(), 2 + 400);

    let mut cursor = ReadCursor::new(&bytes);
    let parsed_list: Vec<AttrItem> = match AttrValue::parse(&mut cursor).unwrap() {
        AttrValue::AttrList(x) => x.iter().collect(),
        _ => panic!("expected an attribute list"),
    };
    assert_eq!(parsed_list, items);
    assert!(cursor.is_empty());

    bytes[1] = 0x91;
    bytes.push(0);
    let mut cursor = ReadCursor::new(&bytes);
    assert_eq!(
        AttrValue::parse(&mut cursor),
        Err(AttrParseError::BadAttrListLength(0x191))
    );
}

#[test]
fn parses_f32() {
    let bytes = [0x01, 0x02, 0x03, 0x04];
    let expected = f32::from_le_bytes(bytes);
    let input = &[FLOATING_POINT, 0x04, 0x01, 0x02, 0x03, 0x04];
    let mut cursor = ReadCursor::new(input.as_slice());
    assert_eq!(
        AttrValue::parse(&mut cursor),
        Ok(AttrValue::FloatingPoint(FloatType::F32(expected)))
    );
}

#[test]
fn parses_f64() {
    let input = &[
        FLOATING_POINT,
        0x08,
        0x01,
        0x02,
        0x03,
        0x04,
        0x05,
        0x06,
        0x07,
        0x08,
    ];
    let expected = f64::from_le_bytes([0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]);
    let mut cursor = ReadCursor::new(input.as_slice());
    assert_eq!(
        AttrValue::parse(&mut cursor),
        Ok(AttrValue::FloatingPoint(FloatType::F64(expected)))
    );
}

#[test]
fn rejects_bad_float_length() {
    let input = &[FLOATING_POINT, 0x07, 0x01, 0x02];
    let mut cursor = ReadCursor::new(input.as_slice());
    assert_eq!(
        AttrValue::parse(&mut cursor),
        Err(AttrParseError::BadFloatLength(7))
    );
}

const STRING_ATTRS: &[StringAttr] = &[
    StringAttr::ConfigId,
    StringAttr::ConfigVersion,
    StringAttr::ConfigDigestAlgorithm,
    StringAttr::MasterResourceId,
    StringAttr::UserAssignedSecondaryOperatorName,
    StringAttr::UserAssignedPrimaryOperatorName,
    StringAttr::UserAssignedSystemName,
    StringAttr::UserSpecificAttributes,
    StringAttr::DeviceManufacturerSoftwareVersion,
    StringAttr::DeviceManufacturerHardwareVersion,
    StringAttr::UserAssignedOwnerName,
    StringAttr::UserAssignedLocation,
    StringAttr::UserAssignedId,
    StringAttr::UserAssignedDeviceName,
    StringAttr::DeviceSerialNumber,
    StringAttr::DeviceSubsetAndConformance,
    StringAttr::ProductNameAndModel,
    StringAttr::DeviceManufacturersName,
];

const UINT_ATTRS: &[UIntAttr] = &[
    UIntAttr::SecureAuthVersion,
    UIntAttr::NumSecurityStatsPerAssoc,
    UIntAttr::NumMasterDefinedDataSetProto,
    UIntAttr::NumOutstationDefinedDataSetProto,
    UIntAttr::NumMasterDefinedDataSets,
    UIntAttr::NumOutstationDefinedDataSets,
    UIntAttr::MaxBinaryOutputPerRequest,
    UIntAttr::LocalTimingAccuracy,
    UIntAttr::DurationOfTimeAccuracy,
    UIntAttr::MaxAnalogOutputIndex,
    UIntAttr::NumAnalogOutputs,
    UIntAttr::MaxBinaryOutputIndex,
    UIntAttr::NumBinaryOutputs,
    UIntAttr::MaxCounterIndex,
    UIntAttr::NumCounter,
    UIntAttr::MaxAnalogInputIndex,
    UIntAttr::NumAnalogInput,
    UIntAttr::MaxDoubleBitBinaryInputIndex,
    UIntAttr::NumDoubleBitBinaryInput,
    UIntAttr::MaxBinaryInputIndex,
    UIntAttr::NumBinaryInput,
    UIntAttr::MaxTxFragmentSize,
    UIntAttr::MaxRxFragmentSize,
];

const BOOL_ATTRS: &[BoolAttr] = &[
    BoolAttr::SupportsAnalogOutputEvents,
    BoolAttr::SupportsBinaryOutputEvents,
    BoolAttr::SupportsFrozenCounterEvents,
    BoolAttr::SupportsFrozenCounters,
    BoolAttr::SupportsCounterEvents,
    BoolAttr::SupportsFrozenAnalogInputs,
    BoolAttr::SupportsAnalogInputEvents,
    BoolAttr::SupportsDoubleBitBinaryInputEvents,
    BoolAttr::SupportsBinaryInputEvents,
];

const TIME_ATTRS: &[TimeAttr] = &[TimeAttr::ConfigBuildDate, TimeAttr::ConfigLastChangeDate];

const OCTET_STRING_ATTRS: &[OctetStringAttr] = &[OctetStringAttr::ConfigDigest];

const FLOAT_ATTRS: &[FloatAttr] = &[
    FloatAttr::DeviceLocationAltitude,
    FloatAttr::DeviceLocationLongitude,
    FloatAttr::DeviceLocationLatitude,
];

const VARIATION_LIST_ATTRS: &[VariationListAttr] = &[VariationListAttr::ListOfVariations];

const LIST: VariationList<'static> = VariationList { data: &[] };

/// one value of every attribute data type
const VALUES: &[AttrValue<'static>] = &[
    AttrValue::VisibleString("abc"),
    AttrValue::UnsignedInt(7),
    AttrValue::SignedInt(1),
    AttrValue::FloatingPoint(FloatType::F32(1.5)),
    AttrValue::OctetString(&[0xCA, 0xFE]),
    AttrValue::Dnp3Time(Timestamp::new(42)),
    AttrValue::BitString(&[0x01]),
    AttrValue::AttrList(LIST),
];

/// every known attribute, its variation, and the value it is parsed from
fn known_attributes() -> Vec<(u8, AttrValue<'static>, KnownAttribute<'static>)> {
    let mut known = Vec::new();
    for &x in STRING_ATTRS {
        known.push((
            x.variation(),
            AttrValue::VisibleString("abc"),
            KnownAttribute::String(x, "abc"),
        ));
    }
    for &x in UINT_ATTRS {
        known.push((
            x.variation(),
            AttrValue::UnsignedInt(7),
            KnownAttribute::UInt(x, 7),
        ));
    }
    for &x in BOOL_ATTRS {
        known.push((
            x.variation(),
            AttrValue::SignedInt(1),
            KnownAttribute::Bool(x, true),
        ));
    }
    for &x in TIME_ATTRS {
        known.push((
            x.variation(),
            AttrValue::Dnp3Time(Timestamp::new(42)),
            KnownAttribute::DNP3Time(x, Timestamp::new(42)),
        ));
    }
    for &x in OCTET_STRING_ATTRS {
        known.push((
            x.variation(),
            AttrValue::OctetString(&[0xCA, 0xFE]),
            KnownAttribute::OctetString(x, &[0xCA, 0xFE]),
        ));
    }
    for &x in FLOAT_ATTRS {
        known.push((
            x.variation(),
            AttrValue::FloatingPoint(FloatType::F32(1.5)),
            KnownAttribute::Float(x, FloatType::F32(1.5)),
        ));
    }
    for &x in VARIATION_LIST_ATTRS {
        known.push((
            x.variation(),
            AttrValue::AttrList(LIST),
            KnownAttribute::AttributeList(x, LIST),
        ));
    }
    known
}

fn default_set(variation: u8, value: AttrValue<'static>) -> Attribute<'static> {
    Attribute {
        set: AttrSet::Default,
        variation,
        value,
    }
}

#[test]
fn known_attribute_variations_are_distinct() {
    let known = known_attributes();
    let variations: alloc::collections::BTreeSet<u8> = known.iter().map(|x| x.0).collect();
    assert_eq!(variations.len(), known.len());
}

#[test]
fn each_known_attribute_is_parsed_from_its_variation() {
    for (variation, value, expected) in known_attributes() {
        assert_eq!(
            AnyAttribute::try_from(&default_set(variation, value)),
            Ok(AnyAttribute::Known(expected)),
            "variation {variation}"
        );
        assert!(
            get_default_desc(variation).is_some(),
            "variation {variation}"
        );
    }
}

#[test]
fn other_variations_are_not_known_attributes() {
    let known: Vec<u8> = known_attributes().iter().map(|x| x.0).collect();
    for variation in (0..=255).filter(|x| !known.contains(x)) {
        for &value in VALUES {
            let attr = default_set(variation, value);
            assert_eq!(AnyAttribute::try_from(&attr), Ok(AnyAttribute::Other(attr)));
        }
        assert!(
            get_default_desc(variation).is_none(),
            "variation {variation}"
        );
    }
}

#[test]
fn known_attributes_report_the_variation_they_were_parsed_from() {
    for variation in 0..=255 {
        for &value in VALUES {
            if let Ok(AnyAttribute::Known(attr)) =
                AnyAttribute::try_from(&default_set(variation, value))
            {
                let reported = match attr {
                    KnownAttribute::AttributeList(x, _) => x.variation(),
                    KnownAttribute::String(x, _) => x.variation(),
                    KnownAttribute::Float(x, _) => x.variation(),
                    KnownAttribute::UInt(x, _) => x.variation(),
                    KnownAttribute::Bool(x, _) => x.variation(),
                    KnownAttribute::OctetString(x, _) => x.variation(),
                    KnownAttribute::DNP3Time(x, _) => x.variation(),
                };
                assert_eq!(reported, variation);
            }
        }
    }
}

mod codec_properties {
    //! Properties of the attribute codec, as a master WRITE builds it and as the outstation's
    //! response writer (the same `HeaderWriter::write_attribute`) encodes values:
    //!
    //! - `attributes_round_trip_in_the_smallest_encoding`: a reserved variation (0, 254, 255)
    //!   or a value longer than 255 bytes is rejected before
    //!   anything is written; any other attribute is written with the data type code and the
    //!   smallest length that `expected_encoding` predicts, and parses back from a response and
    //!   a WRITE with the same set (0 as the default set), variation and value, floats compared
    //!   by their bits.
    //! - `attributes_need_exactly_their_encoded_size`: an attribute that
    //!   `expected_encoding` can encode, of a variation that isn't reserved, fits a buffer of
    //!   exactly its encoded size and fails with `WriteError` one byte short.
    //!
    //! The code, the length and the errors come from `expected_encoding`, independently of the
    //! writer. The value bytes are checked only by parsing them back, so a mistake made in both
    //! the writer and the parser (byte order, sign extension) is left to the `parses_*`
    //! examples, which use hand-written bytes.
    //!
    //! The generator draws each data type, the integers twice as often: integers from the whole
    //! range, from the one and two byte widths, and half the time from the limits of each width
    //! and the values just past them; floats from any bits or the special values; strings and
    //! byte strings up to 300 bytes, around the 255 byte limit, and strings of any characters;
    //! the set from any value, plus the default set and a private set 0 on their own; and a
    //! reserved variation in about an eighth of the cases. It can't produce attribute lists,
    //! which a master never writes; those are only parsed and have their own examples.
    //! `edge_values_round_trip` runs every width limit, the special floats, the default and
    //! private 0 sets and the reserved variations deterministically.

    use super::*;
    use crate::app::FunctionCode;
    use crate::app::format::write::HeaderWriter;
    use crate::app::generated::ranged::RangedVariation;
    use crate::app::parse::options::ParseOptions;
    use crate::app::parse::parser::{HeaderCollection, ObjectHeader, Width};
    use crate::master::Request;
    use crate::master::error::TaskErrorDetail;
    use proptest::prelude::*;

    /// group, variation, qualifier, start and stop
    const HEADER_LEN: usize = 5;

    /// variations that can't carry a value: 0 doesn't exist, 254 requests every attribute
    /// and 255 is the list of attribute variations
    const RESERVED: [u8; 3] = [0, 254, 255];

    /// NaN with several payloads and signs, quiet and signaling, the infinities, both zeros,
    /// the smallest and largest subnormals, and the finite limits
    fn special_f32() -> Vec<f32> {
        vec![
            f32::NAN,
            -f32::NAN,
            f32::from_bits(0x7FC0_0001),
            f32::from_bits(0x7F80_0001),
            f32::from_bits(u32::MAX),
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.0,
            -0.0,
            f32::from_bits(1),
            -f32::from_bits(1),
            f32::from_bits(0x007F_FFFF),
            f32::MIN_POSITIVE,
            f32::MAX,
            f32::MIN,
        ]
    }

    fn special_f64() -> Vec<f64> {
        vec![
            f64::NAN,
            -f64::NAN,
            f64::from_bits(0x7FF8_0000_0000_0001),
            f64::from_bits(0x7FF0_0000_0000_0001),
            f64::from_bits(u64::MAX),
            f64::INFINITY,
            f64::NEG_INFINITY,
            0.0,
            -0.0,
            f64::from_bits(1),
            -f64::from_bits(1),
            f64::from_bits(0x000F_FFFF_FFFF_FFFF),
            f64::MIN_POSITIVE,
            f64::MAX,
            f64::MIN,
        ]
    }

    /// the limits of each unsigned integer encoding width and the values just past them
    fn unsigned_edges() -> Vec<u32> {
        vec![0, 255, 256, 65535, 65536, u32::MAX]
    }

    /// the limits of each signed integer encoding width and the values just past them
    fn signed_edges() -> Vec<i32> {
        vec![
            -129,
            -128,
            127,
            128,
            -32769,
            -32768,
            32767,
            32768,
            i32::MIN,
            i32::MAX,
        ]
    }

    fn bytes() -> impl Strategy<Value = Vec<u8>> {
        prop_oneof![
            Just(Vec::new()),
            prop::collection::vec(any::<u8>(), 0..=300),
            prop::collection::vec(any::<u8>(), 254..=257),
        ]
    }

    fn ascii(len: impl Into<prop::collection::SizeRange>) -> impl Strategy<Value = String> {
        prop::collection::vec(0x20u8..0x7F, len)
            .prop_map(|x| x.into_iter().map(char::from).collect())
    }

    fn string() -> impl Strategy<Value = String> {
        prop_oneof![
            Just(String::new()),
            ascii(0..=300),
            ascii(254..=257),
            prop::collection::vec(any::<char>(), 0..=80).prop_map(String::from_iter),
        ]
    }

    /// any value, values of the one and two byte widths, and half the time a width limit
    fn unsigned() -> impl Strategy<Value = u32> {
        prop_oneof![
            1 => any::<u32>(),
            1 => 0..=0xFFu32,
            1 => 0..=0xFFFFu32,
            3 => prop::sample::select(unsigned_edges()),
        ]
    }

    /// the same for signed values
    fn signed() -> impl Strategy<Value = i32> {
        prop_oneof![
            1 => any::<i32>(),
            1 => -128..=127i32,
            1 => -32768..=32767i32,
            3 => prop::sample::select(signed_edges()),
        ]
    }

    /// each data type, the integers twice as often since each has three widths and their
    /// limits to reach
    fn value() -> impl Strategy<Value = OwnedAttrValue> {
        prop_oneof![
            1 => string().prop_map(OwnedAttrValue::VisibleString),
            2 => unsigned().prop_map(OwnedAttrValue::UnsignedInt),
            2 => signed().prop_map(OwnedAttrValue::SignedInt),
            1 => prop_oneof![
                any::<u32>().prop_map(f32::from_bits),
                prop::sample::select(special_f32()),
            ]
            .prop_map(|x| OwnedAttrValue::FloatingPoint(FloatType::F32(x))),
            1 => prop_oneof![
                any::<u64>().prop_map(f64::from_bits),
                prop::sample::select(special_f64()),
            ]
            .prop_map(|x| OwnedAttrValue::FloatingPoint(FloatType::F64(x))),
            1 => bytes().prop_map(OwnedAttrValue::OctetString),
            1 => prop_oneof![
                0..=Timestamp::MAX_VALUE,
                prop::sample::select(vec![0, Timestamp::MAX_VALUE]),
            ]
            .prop_map(|x| OwnedAttrValue::Dnp3Time(Timestamp::new(x))),
            1 => bytes().prop_map(OwnedAttrValue::BitString),
        ]
    }

    fn attribute() -> impl Strategy<Value = OwnedAttribute> {
        (
            // set 0, the default set, is drawn on its own as well
            prop_oneof![
                4 => any::<u8>().prop_map(AttrSet::new),
                1 => Just(AttrSet::Default),
            ],
            // a reserved variation is rejected before the value is looked at, so an eighth
            // of the cases is enough
            prop_oneof![
                7 => any::<u8>(),
                1 => prop::sample::select(RESERVED.to_vec()),
            ],
            value(),
        )
            .prop_map(|(set, variation, value)| OwnedAttribute::new(set, variation, value))
    }

    /// the data type code, and the smallest length that holds the value or the length of
    /// variable data too long to encode
    fn expected_encoding(value: &OwnedAttrValue) -> (u8, Result<u8, usize>) {
        let variable = |bytes: &[u8]| u8::try_from(bytes.len()).map_err(|_| bytes.len());
        match value {
            OwnedAttrValue::VisibleString(x) => (1, variable(x.as_bytes())),
            OwnedAttrValue::UnsignedInt(x) => {
                let len = if *x <= 0xFF {
                    1
                } else if *x <= 0xFFFF {
                    2
                } else {
                    4
                };
                (2, Ok(len))
            }
            OwnedAttrValue::SignedInt(x) => {
                let len = if (-128..=127).contains(x) {
                    1
                } else if (-32768..=32767).contains(x) {
                    2
                } else {
                    4
                };
                (3, Ok(len))
            }
            OwnedAttrValue::FloatingPoint(FloatType::F32(_)) => (4, Ok(4)),
            OwnedAttrValue::FloatingPoint(FloatType::F64(_)) => (4, Ok(8)),
            OwnedAttrValue::OctetString(x) => (5, variable(x)),
            OwnedAttrValue::BitString(x) => (6, variable(x)),
            OwnedAttrValue::Dnp3Time(_) => (7, Ok(6)),
        }
    }

    /// the encoded size of the header and the attribute, and its data type and length octets
    fn encoded_size(len: u8) -> usize {
        HEADER_LEN + 2 + usize::from(len)
    }

    /// equal, comparing floats by their bits so that NaN equals itself
    fn same_value(lhs: &OwnedAttrValue, rhs: &OwnedAttrValue) -> bool {
        match (lhs, rhs) {
            (
                OwnedAttrValue::FloatingPoint(FloatType::F32(x)),
                OwnedAttrValue::FloatingPoint(FloatType::F32(y)),
            ) => x.to_bits() == y.to_bits(),
            (
                OwnedAttrValue::FloatingPoint(FloatType::F64(x)),
                OwnedAttrValue::FloatingPoint(FloatType::F64(y)),
            ) => x.to_bits() == y.to_bits(),
            _ => lhs == rhs,
        }
    }

    /// writes the attribute as a master request does, returning the result and the bytes
    /// written
    fn write(attr: &OwnedAttribute, buffer: &mut [u8]) -> (Result<(), TaskErrorDetail>, Vec<u8>) {
        let mut cursor = WriteCursor::new(buffer);
        let result = Request::new()
            .add_attribute(attr.clone())
            .write(&mut HeaderWriter::new(&mut cursor));
        (result, cursor.written().to_vec())
    }

    /// the only header, a g0 attribute in a one-byte range of the set
    fn parse_one(function: FunctionCode, bytes: &[u8]) -> Option<OwnedAttribute> {
        let headers = HeaderCollection::parse(ParseOptions::default(), function, bytes).ok()?;
        match headers.get_only_header().ok()? {
            ObjectHeader::Range(Width::One, range, RangedVariation::Group0(attrs)) => {
                let attr = attrs.single()?;
                (range.get_start() == u16::from(attr.set.value())).then_some(())?;
                attr.to_owned()
            }
            _ => None,
        }
    }

    /// the attribute parses back from a response and a WRITE in the smallest encoding, or it
    /// can't be written, and nothing is written, because of its variation or its length
    fn check_round_trip(attr: &OwnedAttribute) -> Result<(), TestCaseError> {
        let (code, len) = expected_encoding(&attr.value);
        let mut buffer = [0u8; 512];
        let (result, written) = write(attr, &mut buffer);
        if RESERVED.contains(&attr.variation) {
            let err = BadEncoding::Attribute(BadAttribute::Reserved(attr.variation));
            prop_assert_eq!(result, Err(err.into()));
            prop_assert_eq!(written, Vec::<u8>::new());
            return Ok(());
        }
        match len {
            Ok(len) => {
                prop_assert_eq!(attr.value.check_encodable(), Ok(()));
                prop_assert_eq!(result, Ok(()));
                prop_assert_eq!(written.len(), encoded_size(len));
                prop_assert_eq!(&written[HEADER_LEN..HEADER_LEN + 2], &[code, len]);
                let expected_set = attr.set;
                for function in [FunctionCode::Response, FunctionCode::Write] {
                    let parsed = parse_one(function, &written);
                    prop_assert!(
                        parsed
                            .as_ref()
                            .is_some_and(|parsed| parsed.set == expected_set
                                && parsed.variation == attr.variation
                                && same_value(&parsed.value, &attr.value)),
                        "{:?} parsed as {:?}",
                        function,
                        parsed
                    );
                }
            }
            Err(len) => {
                let err = AttrTooLong(len);
                prop_assert_eq!(attr.value.check_encodable(), Err(err));
                prop_assert_eq!(result, Err(BadEncoding::Attribute(err.into()).into()));
                prop_assert_eq!(written, Vec::<u8>::new());
            }
        }
        Ok(())
    }

    #[test]
    fn edge_values_round_trip() {
        let values = special_f32()
            .into_iter()
            .map(|x| OwnedAttrValue::FloatingPoint(FloatType::F32(x)))
            .chain(
                special_f64()
                    .into_iter()
                    .map(|x| OwnedAttrValue::FloatingPoint(FloatType::F64(x))),
            )
            .chain(
                unsigned_edges()
                    .into_iter()
                    .map(OwnedAttrValue::UnsignedInt),
            )
            .chain(signed_edges().into_iter().map(OwnedAttrValue::SignedInt))
            // around zero, and one below the one and two byte limits
            .chain([-1, 0, 1, 126, 32766].map(OwnedAttrValue::SignedInt))
            .chain([
                OwnedAttrValue::VisibleString(String::new()),
                OwnedAttrValue::OctetString(Vec::new()),
                OwnedAttrValue::BitString(Vec::new()),
                OwnedAttrValue::VisibleString("x".repeat(255)),
                OwnedAttrValue::VisibleString("x".repeat(256)),
                OwnedAttrValue::VisibleString("a".repeat(256)),
                OwnedAttrValue::OctetString(vec![0xAA; 256]),
            ]);
        let variations = [1, var::DEVICE_MANUFACTURER_NAME, 253]
            .into_iter()
            .chain(RESERVED);
        for value in values {
            for set in [AttrSet::Default, AttrSet::new(255)] {
                for variation in variations.clone() {
                    let attr = OwnedAttribute::new(set, variation, value.clone());
                    check_round_trip(&attr).unwrap();
                }
            }
        }
    }

    proptest! {
        #![proptest_config(crate::util::test_support::proptest_config(512))]

        #[test]
        fn attributes_round_trip_in_the_smallest_encoding(attr in attribute()) {
            check_round_trip(&attr)?;
        }

        #[test]
        fn attributes_need_exactly_their_encoded_size(attr in attribute()) {
            if let (false, (_, Ok(len))) = (RESERVED.contains(&attr.variation), expected_encoding(&attr.value)) {
                let mut buffer = vec![0u8; encoded_size(len)];
                prop_assert_eq!(write(&attr, &mut buffer).0, Ok(()));
                let one_short = buffer.split_last_mut().map(|(_, rest)| write(&attr, rest).0);
                prop_assert_eq!(one_short, Some(Err(TaskErrorDetail::WriteError)));
            }
        }
    }
}
