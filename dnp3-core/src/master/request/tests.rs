// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::*;
use crate::app::attr::{AttrSet, OwnedAttribute};
use crate::app::control::{Group41Var3, Group41Var4};
use crate::app::format::write::HeaderWriter;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::{HeaderCollection, ObjectHeader};
use crate::app::variations::*;
use crate::app::{FreezeInterval, FunctionCode};
use crate::master::error::{BadEncoding, CommandResponseError, TaskErrorDetail};
use scursor::WriteCursor;

fn check(sent: &CommandHeader, echo: &CommandHeader, expected: Result<(), CommandResponseError>) {
    let mut buffer = [0u8; 64];
    let mut cursor = WriteCursor::new(&mut buffer);
    echo.write(&mut HeaderWriter::new(&mut cursor)).unwrap();
    let headers = HeaderCollection::parse(
        ParseOptions::default(),
        FunctionCode::Response,
        cursor.written(),
    )
    .unwrap();
    assert_eq!(
        CommandHeaders::single(sent.clone()).compare(headers),
        expected
    );
}

const OTHER_NAN_F32: f32 = f32::from_bits(0x7FC0_0001);
const OTHER_NAN_F64: f64 = f64::from_bits(0x7FF8_0000_0000_0001);

/// a sent command and its echo, with 1-byte and then 2-byte addressing
fn echo_pairs<C: Command>(sent: C, echo: C) -> [(CommandHeader, CommandHeader); 2] {
    [
        (CommandHeader::new(sent, 3u8), CommandHeader::new(echo, 3u8)),
        (
            CommandHeader::new(sent, 259u16),
            CommandHeader::new(echo, 259u16),
        ),
    ]
}

/// each pair of g41v3 and g41v4 values, with both index widths
fn float_pairs(
    values: &[(f32, f32)],
    values64: &[(f64, f64)],
) -> Vec<(CommandHeader, CommandHeader)> {
    values
        .iter()
        .flat_map(|&(sent, echo)| echo_pairs(Group41Var3::new(sent), Group41Var3::new(echo)))
        .chain(
            values64.iter().flat_map(|&(sent, echo)| {
                echo_pairs(Group41Var4::new(sent), Group41Var4::new(echo))
            }),
        )
        .collect()
}

#[test]
fn exact_nan_echo_matches() {
    assert_ne!(f32::NAN.to_bits(), OTHER_NAN_F32.to_bits());
    assert_ne!(f64::NAN.to_bits(), OTHER_NAN_F64.to_bits());
    let pairs = float_pairs(
        &[(f32::NAN, f32::NAN), (OTHER_NAN_F32, OTHER_NAN_F32)],
        &[(f64::NAN, f64::NAN), (OTHER_NAN_F64, OTHER_NAN_F64)],
    );
    assert_eq!(pairs.len(), 8);
    for (sent, echo) in pairs {
        check(&sent, &echo, Ok(()));
    }
}

#[test]
fn changed_float_value_is_an_object_value_mismatch() {
    let pairs = float_pairs(
        &[
            (2.5, 3.5),
            (f32::NAN, 2.5),
            (2.5, f32::NAN),
            (f32::NAN, OTHER_NAN_F32),
        ],
        &[
            (2.5, 3.5),
            (f64::NAN, 2.5),
            (2.5, f64::NAN),
            (f64::NAN, OTHER_NAN_F64),
        ],
    );
    assert_eq!(pairs.len(), 16);
    for (sent, echo) in pairs {
        check(&sent, &echo, Err(CommandResponseError::ObjectValueMismatch));
    }
}

#[test]
fn echo_with_the_other_signed_zero_is_an_object_value_mismatch() {
    let pairs = float_pairs(&[(0.0, -0.0), (-0.0, 0.0)], &[(0.0, -0.0), (-0.0, 0.0)]);
    assert_eq!(pairs.len(), 8);
    for (sent, echo) in pairs {
        check(&sent, &echo, Err(CommandResponseError::ObjectValueMismatch));
    }
}

#[test]
fn attribute_with_a_variation_that_cannot_carry_a_value_leaves_the_cursor_untouched() {
    use crate::app::attr::{var, BadAttribute, OwnedAttrValue};

    let request = |variation| {
        Request::new()
            .add_all_objects(Variation::Group60Var1)
            .add_attribute(OwnedAttribute::new(
                AttrSet::Default,
                variation,
                OwnedAttrValue::UnsignedInt(0),
            ))
    };

    for variation in [
        0,
        var::ALL_ATTRIBUTES_REQUEST,
        var::LIST_OF_ATTRIBUTE_VARIATIONS,
    ] {
        let mut buffer = [0u8; 64];
        let mut cursor = WriteCursor::new(&mut buffer);
        cursor.write_u8(0xAA).unwrap();

        assert_eq!(
            request(variation).write(&mut HeaderWriter::new(&mut cursor)),
            Err(BadEncoding::Attribute(BadAttribute::BadVariation(variation)).into())
        );
        assert_eq!(cursor.written(), &[0xAA]);
    }

    let mut buffer = [0u8; 64];
    let mut cursor = WriteCursor::new(&mut buffer);
    request(var::DEVICE_MANUFACTURER_NAME)
        .write(&mut HeaderWriter::new(&mut cursor))
        .unwrap();
    assert_eq!(
        cursor.written(),
        &[60, 1, 0x06, 0, 252, 0x00, 0, 0, 2, 1, 0]
    );
}

#[test]
fn read_of_group0_var0_leaves_the_cursor_untouched() {
    const G0V0: Variation = Variation::Group0(0);
    let expected: Result<(), TaskErrorDetail> = Err(BadEncoding::UndefinedVariation(G0V0).into());

    let valid = || ReadRequest::new().add_all_objects(Variation::Group60Var1);
    for request in [
        ReadRequest::new().add_all_objects(G0V0),
        ReadRequest::new().add_one_byte_range(G0V0, 1, 2),
        ReadRequest::new().add_two_byte_range(G0V0, 1, 2),
        ReadRequest::new().add_one_byte_limited_count(G0V0, 1),
        ReadRequest::new().add_two_byte_limited_count(G0V0, 1),
        valid().add_all_objects(G0V0),
        valid().add_one_byte_range(G0V0, 1, 2),
        valid().add_two_byte_range(G0V0, 1, 2),
        valid().add_one_byte_limited_count(G0V0, 1),
        valid().add_two_byte_limited_count(G0V0, 1),
    ] {
        let mut buffer = [0u8; 64];
        let mut cursor = WriteCursor::new(&mut buffer);
        cursor.write_u8(0xAA).unwrap();
        assert_eq!(
            request.format(&mut HeaderWriter::new(&mut cursor)),
            expected,
            "{request:?}"
        );
        assert_eq!(cursor.written(), &[0xAA], "{request:?}");
    }

    let valid = || Request::new().add_all_objects(Variation::Group60Var1);
    for request in [
        valid().add_all_objects(G0V0),
        valid().add_one_byte_range(G0V0, 1, 2),
        valid().add_two_byte_range(G0V0, 1, 2),
        valid().add_one_byte_limited_count(G0V0, 1),
        valid().add_two_byte_limited_count(G0V0, 1),
    ] {
        let mut buffer = [0u8; 64];
        let mut cursor = WriteCursor::new(&mut buffer);
        cursor.write_u8(0xAA).unwrap();
        assert_eq!(
            request.write(&mut HeaderWriter::new(&mut cursor)),
            expected,
            "{request:?}"
        );
        assert_eq!(cursor.written(), &[0xAA], "{request:?}");
    }
}

/// The master writes the any-variations of the output command groups, which only an
/// ASSIGN_CLASS accepts, with all objects and ranges, and the outstation parses that request back
/// as written. Catches the master refusing them as undefined, and either one written as another
/// group or variation
#[test]
fn output_command_any_variations_are_written_as_g12v0_and_g41v0() {
    let request = Request::new()
        .add_all_objects(Variation::Group60Var3)
        .add_all_objects(Variation::Group12Var0)
        .add_all_objects(Variation::Group41Var0)
        .add_one_byte_range(Variation::Group41Var0, 0, 3)
        .add_two_byte_range(Variation::Group12Var0, 1, 0x0203);
    let mut buffer = [0u8; 64];
    let mut cursor = WriteCursor::new(&mut buffer);
    request.write(&mut HeaderWriter::new(&mut cursor)).unwrap();
    let written = cursor.written();
    assert_eq!(
        written,
        [
            60, 3, 0x06, 12, 0, 0x06, 41, 0, 0x06, 41, 0, 0x00, 0, 3, 12, 0, 0x01, 1, 0, 0x03,
            0x02,
        ]
    );

    let headers =
        HeaderCollection::parse(ParseOptions::default(), FunctionCode::AssignClass, written)
            .unwrap();
    let variations: Vec<Variation> = headers.iter().map(|header| header.variation()).collect();
    assert_eq!(
        variations,
        [
            Variation::Group60Var3,
            Variation::Group12Var0,
            Variation::Group41Var0,
            Variation::Group41Var0,
            Variation::Group12Var0,
        ]
    );
}

mod round_trip {
    //! READ requests and `Request` headers as the master writes them, against oracles
    //! that share no code with it: a hand encoding of each header (`model_request`,
    //! `model_header`, `Qualifier::bytes`, `freeze_bytes`), and for which headers the
    //! outstation accepts, the READ table `read_accepts` in
    //! `app/parse/header_identity_tests.rs`, written apart from the parser. The outstation's
    //! parser reads the bytes back as a second check.
    //!
    //! Generated: for each qualifier kind, variations a READ accepts with it, less often ones
    //! it doesn't, and rarely g0v0, in any header position, with groups 0, 110 and 111 no more
    //! likely than the others; one and two-byte ranges, with single indices and the ends more
    //! likely; one and two-byte counts, with 0, 1, 255 and the maximum more likely; READ
    //! requests of up to six headers, device attribute reads and class scans of any classes,
    //! added in any order to an empty request; a `Request` of up to five READ headers, class
    //! headers and g50v2 freeze times, with a time and interval of 0 or any value.
    //!
    //! Not generated: a group and variation that isn't a `Variation`, attribute headers in a
    //! `Request` (see `app/attr.rs` and the attribute example above), and requests
    //! longer than the write buffer.

    use super::*;
    use crate::app::gen::count::CountVariation;
    use crate::app::parse::header_identity_tests::{read_accepts, ReadKind};
    use crate::app::parse::parser::{ReadQualifier, Width};
    use crate::app::EventClasses;
    use crate::app::Timestamp;
    use crate::app::{ObjectParseError, QualifierCode};

    use proptest::prelude::*;

    /// The qualifier of a READ header as the master should write it
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Qualifier {
        AllObjects,
        Range8(u8, u8),
        Range16(u16, u16),
        Count8(u8),
        Count16(u16),
    }

    impl Qualifier {
        fn code(self) -> QualifierCode {
            match self {
                Qualifier::AllObjects => QualifierCode::AllObjects,
                Qualifier::Range8(..) => QualifierCode::Range8,
                Qualifier::Range16(..) => QualifierCode::Range16,
                Qualifier::Count8(_) => QualifierCode::Count8,
                Qualifier::Count16(_) => QualifierCode::Count16,
            }
        }

        /// the qualifier byte, then the start and stop or the count
        fn bytes(self) -> Vec<u8> {
            match self {
                Qualifier::AllObjects => vec![0x06],
                Qualifier::Range8(start, stop) => vec![0x00, start, stop],
                Qualifier::Range16(start, stop) => {
                    [&[0x01][..], &start.to_le_bytes(), &stop.to_le_bytes()].concat()
                }
                Qualifier::Count8(count) => vec![0x07, count],
                Qualifier::Count16(count) => [&[0x08][..], &count.to_le_bytes()].concat(),
            }
        }

        fn parsed(qualifier: ReadQualifier) -> Self {
            let narrow = |x: u16| u8::try_from(x).unwrap();
            match qualifier {
                ReadQualifier::AllObjects => Qualifier::AllObjects,
                ReadQualifier::Range(Width::One, range) => {
                    Qualifier::Range8(narrow(range.get_start()), narrow(range.get_stop()))
                }
                ReadQualifier::Range(Width::Two, range) => {
                    Qualifier::Range16(range.get_start(), range.get_stop())
                }
                ReadQualifier::Count(Width::One, count) => Qualifier::Count8(narrow(count)),
                ReadQualifier::Count(Width::Two, count) => Qualifier::Count16(count),
            }
        }
    }

    /// A READ header: the group and variation on the wire, and the qualifier
    type ModelHeader = ((u8, u8), Qualifier);

    fn model_header(header: ReadHeader) -> ModelHeader {
        let (variation, qualifier) = match header {
            ReadHeader::Range8 {
                variation,
                start,
                stop,
            } => (variation, Qualifier::Range8(start, stop)),
            ReadHeader::Range16 {
                variation,
                start,
                stop,
            } => (variation, Qualifier::Range16(start, stop)),
            ReadHeader::AllObjects { variation } => (variation, Qualifier::AllObjects),
            ReadHeader::LimitedCount8 { variation, count } => (variation, Qualifier::Count8(count)),
            ReadHeader::LimitedCount16 { variation, count } => {
                (variation, Qualifier::Count16(count))
            }
        };
        (variation.to_group_and_var(), qualifier)
    }

    /// A header, or the headers for classes, that a READ request adds
    #[derive(Clone, Copy, Debug)]
    enum ReadOp {
        Header(ReadHeader),
        /// the variation and set of a device attribute read
        DeviceAttribute(u8, u8),
        Classes(Classes),
    }

    fn model_op(op: ReadOp) -> Vec<ModelHeader> {
        match op {
            ReadOp::Header(header) => vec![model_header(header)],
            ReadOp::DeviceAttribute(variation, set) => {
                vec![((0, variation), Qualifier::Range8(set, set))]
            }
            // the event classes first, then class 0
            ReadOp::Classes(classes) => [
                (classes.events.class1, (60, 2)),
                (classes.events.class2, (60, 3)),
                (classes.events.class3, (60, 4)),
                (classes.class0, (60, 1)),
            ]
            .into_iter()
            .filter(|(enabled, _)| *enabled)
            .map(|(_, group_var)| (group_var, Qualifier::AllObjects))
            .collect(),
        }
    }

    fn model_request(ops: &[ReadOp]) -> Vec<ModelHeader> {
        ops.iter().copied().flat_map(model_op).collect()
    }

    /// the request built through the public add method for each op
    fn build_request(ops: &[ReadOp]) -> ReadRequest {
        ops.iter()
            .fold(ReadRequest::new(), |request, op| match *op {
                ReadOp::Classes(classes) => request.add_classes(classes),
                ReadOp::DeviceAttribute(variation, set) => {
                    request.add_device_attribute(variation, AttrSet::new(set))
                }
                ReadOp::Header(ReadHeader::Range8 {
                    variation,
                    start,
                    stop,
                }) => request.add_one_byte_range(variation, start, stop),
                ReadOp::Header(ReadHeader::Range16 {
                    variation,
                    start,
                    stop,
                }) => request.add_two_byte_range(variation, start, stop),
                ReadOp::Header(ReadHeader::AllObjects { variation }) => {
                    request.add_all_objects(variation)
                }
                ReadOp::Header(ReadHeader::LimitedCount8 { variation, count }) => {
                    request.add_one_byte_limited_count(variation, count)
                }
                ReadOp::Header(ReadHeader::LimitedCount16 { variation, count }) => {
                    request.add_two_byte_limited_count(variation, count)
                }
            })
    }

    fn model_bytes(&((group, var), qualifier): &ModelHeader) -> Vec<u8> {
        [vec![group, var], qualifier.bytes()].concat()
    }

    /// The headers of a READ request as the outstation parses them
    fn parse_read(bytes: &[u8]) -> Result<Vec<ModelHeader>, ObjectParseError> {
        HeaderCollection::parse(ParseOptions::default(), FunctionCode::Read, bytes)
            .map(read_headers)
    }

    /// the headers of a parsed READ request; the iterator stays exhausted once it ends
    fn read_headers(headers: HeaderCollection) -> Vec<ModelHeader> {
        let mut iter = headers.iter();
        let parsed = iter
            .by_ref()
            .map(|header| match header {
                ObjectHeader::HeaderOnly(variation, qualifier) => {
                    (variation.to_group_and_var(), Qualifier::parsed(qualifier))
                }
                other => panic!("not a READ header: {other:?}"),
            })
            .collect();
        assert!(iter.next().is_none());
        assert!(iter.next().is_none());
        parsed
    }

    impl Qualifier {
        fn kind(self) -> ReadKind {
            match self {
                Qualifier::AllObjects => ReadKind::AllObjects,
                Qualifier::Range8(..) | Qualifier::Range16(..) => ReadKind::Range,
                Qualifier::Count8(_) | Qualifier::Count16(_) => ReadKind::Count,
            }
        }
    }

    /// what the outstation should parse from the header alone: a READ knows the variations
    /// `Variation::lookup` does, so g12v0 and g41v0, which the master writes, are unknown
    fn expected(header: &ModelHeader) -> Result<ModelHeader, ObjectParseError> {
        let ((group, var), qualifier) = *header;
        match Variation::lookup(group, var) {
            None => Err(ObjectParseError::UnknownGroupVariation(group, var)),
            Some(variation) if read_accepts(qualifier.kind(), variation) => Ok(*header),
            Some(variation) => Err(ObjectParseError::InvalidQualifierForVariation(
                variation,
                qualifier.code(),
            )),
        }
    }

    /// one of the variations, with groups 0, 110 and 111, which have a variation for every
    /// byte, no more likely than the others
    fn one_of(variations: Vec<Variation>) -> impl Strategy<Value = Variation> {
        let (strings, others): (Vec<Variation>, Vec<Variation>) = variations
            .into_iter()
            .partition(|v| matches!(v.to_group_and_var().0, 0 | 110 | 111));
        prop_oneof![
            3 => prop::sample::select(others),
            1 => prop::sample::select(strings),
        ]
    }

    /// a variation a READ accepts with this kind of qualifier, less often one it doesn't, such
    /// as g12v0 and g41v0, which the master writes and only an ASSIGN_CLASS accepts, and rarely
    /// g0v0, which names no object, so the master can't write it
    fn variation(kind: ReadKind) -> impl Strategy<Value = Variation> {
        let (accepted, mut rejected): (Vec<Variation>, Vec<Variation>) =
            Variation::all().partition(|v| read_accepts(kind, *v));
        // `Variation::all` gives what `Variation::lookup` knows, which excludes these two
        rejected.extend([Variation::Group12Var0, Variation::Group41Var0]);
        prop_oneof![
            12 => one_of(accepted),
            4 => one_of(rejected),
            1 => Just(Variation::Group0(0)),
        ]
    }

    /// a start and stop, with single indices, the whole range and its ends more likely
    fn range<T>(max: T) -> impl Strategy<Value = (T, T)>
    where
        T: Arbitrary + Copy + Ord + Default + core::fmt::Debug + 'static,
    {
        let zero = T::default();
        prop_oneof![
            2 => (any::<T>(), any::<T>()).prop_map(|(a, b)| (a.min(b), a.max(b))),
            1 => any::<T>().prop_map(|a| (a, a)),
            1 => prop::sample::select(vec![(zero, zero), (zero, max), (max, max)]),
        ]
    }

    /// a count, with these boundary values more likely
    fn count<T>(boundaries: Vec<T>) -> impl Strategy<Value = T>
    where
        T: Arbitrary + Clone + core::fmt::Debug + 'static,
    {
        prop_oneof![
            2 => any::<T>(),
            1 => prop::sample::select(boundaries),
        ]
    }

    fn read_header() -> impl Strategy<Value = ReadHeader> {
        prop_oneof![
            (variation(ReadKind::Range), range(u8::MAX)).prop_map(|(variation, (start, stop))| {
                ReadHeader::Range8 {
                    variation,
                    start,
                    stop,
                }
            }),
            (variation(ReadKind::Range), range(u16::MAX)).prop_map(|(variation, (start, stop))| {
                ReadHeader::Range16 {
                    variation,
                    start,
                    stop,
                }
            }),
            variation(ReadKind::AllObjects)
                .prop_map(|variation| ReadHeader::AllObjects { variation }),
            (variation(ReadKind::Count), count(vec![0, 1, u8::MAX]))
                .prop_map(|(variation, count)| ReadHeader::LimitedCount8 { variation, count }),
            (
                variation(ReadKind::Count),
                count(vec![0, 1, 255, 256, u16::MAX])
            )
                .prop_map(|(variation, count)| ReadHeader::LimitedCount16 { variation, count }),
        ]
    }

    fn read_op() -> impl Strategy<Value = ReadOp> {
        prop_oneof![
            4 => read_header().prop_map(ReadOp::Header),
            1 => (count(vec![0, 254, 255]), any::<u8>())
                .prop_map(|(variation, set)| ReadOp::DeviceAttribute(variation, set)),
            1 => any::<[bool; 4]>().prop_map(|[class0, class1, class2, class3]| {
                ReadOp::Classes(Classes::new(class0, EventClasses::new(class1, class2, class3)))
            }),
        ]
    }

    #[derive(Clone, Debug)]
    enum Item {
        Read(ReadHeader),
        Classes(Classes),
        /// the time and interval of a g50v2
        Freeze(u64, u32),
    }

    fn item() -> impl Strategy<Value = Item> {
        prop_oneof![
            read_header().prop_map(Item::Read),
            any::<[bool; 4]>().prop_map(|[class0, class1, class2, class3]| {
                Item::Classes(Classes::new(
                    class0,
                    EventClasses::new(class1, class2, class3),
                ))
            }),
            (
                prop_oneof![Just(0), 0..=Timestamp::MAX_VALUE],
                prop_oneof![Just(0), any::<u32>()],
            )
                .prop_map(|(time, interval)| Item::Freeze(time, interval)),
        ]
    }

    fn add(request: Request, item: &Item) -> Request {
        match *item {
            Item::Read(ReadHeader::Range8 {
                variation,
                start,
                stop,
            }) => request.add_one_byte_range(variation, start, stop),
            Item::Read(ReadHeader::Range16 {
                variation,
                start,
                stop,
            }) => request.add_two_byte_range(variation, start, stop),
            Item::Read(ReadHeader::AllObjects { variation }) => request.add_all_objects(variation),
            Item::Read(ReadHeader::LimitedCount8 { variation, count }) => {
                request.add_one_byte_limited_count(variation, count)
            }
            Item::Read(ReadHeader::LimitedCount16 { variation, count }) => {
                request.add_two_byte_limited_count(variation, count)
            }
            Item::Classes(classes) => request.add_classes(classes),
            Item::Freeze(time, interval) => {
                request.add_freeze_interval(FreezeInterval::new(Timestamp::new(time), interval))
            }
        }
    }

    /// a g50v2 with a count of one: the 48-bit time, then the 32-bit interval
    fn freeze_bytes(time: u64, interval: u32) -> Vec<u8> {
        [
            &[50, 2, 0x07, 1][..],
            &time.to_le_bytes()[..6],
            &interval.to_le_bytes(),
        ]
        .concat()
    }

    /// found by `read_requests_parse_to_the_headers_written`: variation 0 names no device
    /// attribute, so the read fails before anything is written
    #[test]
    fn device_attribute_read_of_variation_0_leaves_the_cursor_untouched() {
        let mut buffer = [0; 16];
        let mut cursor = WriteCursor::new(&mut buffer);
        assert_eq!(
            ReadRequest::new()
                .add_device_attribute(0u8, AttrSet::new(7))
                .format(&mut HeaderWriter::new(&mut cursor)),
            Err(BadEncoding::UndefinedVariation(Variation::Group0(0)).into())
        );
        assert_eq!(cursor.written(), [0u8; 0]);
    }

    proptest! {
        #![proptest_config(crate::util::test_support::proptest_config(512))]

        /// A READ request is written as its headers, and the outstation parses each header
        /// back to what was written, alone or together, unless a READ doesn't accept the
        /// variation with that qualifier. A request with a header for g0v0 in any position,
        /// which names no object, fails and writes nothing
        #[test]
        fn read_requests_parse_to_the_headers_written(
            ops in prop::collection::vec(read_op(), 0..7)
        ) {
            let request = build_request(&ops);
            let mut buffer = [0; 256];
            let mut cursor = WriteCursor::new(&mut buffer);
            let result = request.format(&mut HeaderWriter::new(&mut cursor));
            let model = model_request(&ops);
            if model.iter().any(|(group_var, _)| *group_var == (0, 0)) {
                prop_assert_eq!(
                    result,
                    Err(BadEncoding::UndefinedVariation(Variation::Group0(0)).into())
                );
                prop_assert_eq!(cursor.written(), &[0u8; 0]);
                return Ok(());
            }
            prop_assert_eq!(result, Ok(()));
            let written = cursor.written();
            prop_assert_eq!(written, model.iter().flat_map(model_bytes).collect::<Vec<u8>>());

            for header in &model {
                prop_assert_eq!(
                    parse_read(&model_bytes(header)),
                    expected(header).map(|header| vec![header])
                );
            }
            let expected: Result<Vec<ModelHeader>, ObjectParseError> =
                model.iter().map(expected).collect();
            prop_assert_eq!(parse_read(written), expected);
        }

        /// A `Request` is written as the READ-style headers, class headers and g50v2 freeze
        /// times it holds, in order, and each g50v2 parses back to its time and interval.
        /// Headers with a READ of g0v0 in any position fail and write nothing. Attribute
        /// headers aren't generated: `app/attr.rs` tests their values, and
        /// `attribute_with_a_variation_that_cannot_carry_a_value_leaves_the_cursor_untouched`
        /// the header
        #[test]
        fn headers_are_written_in_order(items in prop::collection::vec(item(), 0..6)) {
            let request = items.iter().fold(Request::new(), add);
            let mut buffer = [0; 256];
            let mut cursor = WriteCursor::new(&mut buffer);
            let result = request.write(&mut HeaderWriter::new(&mut cursor));
            let g0v0 = Variation::Group0(0);
            if items
                .iter()
                .any(|item| matches!(item, Item::Read(header) if header.variation() == g0v0))
            {
                prop_assert_eq!(
                    result,
                    Err(BadEncoding::UndefinedVariation(g0v0).into())
                );
                prop_assert_eq!(cursor.written(), &[0u8; 0]);
                return Ok(());
            }
            prop_assert_eq!(result, Ok(()));
            let expected: Vec<u8> = items
                .iter()
                .flat_map(|item| match *item {
                    Item::Read(header) => model_bytes(&model_header(header)),
                    Item::Classes(classes) => model_op(ReadOp::Classes(classes))
                        .iter()
                        .flat_map(model_bytes)
                        .collect(),
                    Item::Freeze(time, interval) => freeze_bytes(time, interval),
                })
                .collect();
            prop_assert_eq!(cursor.written(), expected);

            for item in &items {
                let Item::Freeze(time, interval) = *item else {
                    continue;
                };
                let bytes = freeze_bytes(time, interval);
                let parsed = HeaderCollection::parse(
                    ParseOptions::default(),
                    FunctionCode::FreezeAtTime,
                    &bytes,
                )
                .unwrap()
                .get_only_header()
                .unwrap();
                let ObjectHeader::Count(Width::One, 1, CountVariation::Group50Var2(objects)) =
                    parsed
                else {
                    return Err(TestCaseError::fail(format!("{parsed:?}")));
                };
                prop_assert_eq!(
                    objects.single(),
                    Some(Group50Var2 {
                        time: Timestamp::new(time),
                        interval
                    })
                );
            }
        }
    }
}
