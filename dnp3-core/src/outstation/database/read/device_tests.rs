// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The objects of the g50v1 and g80v1 headers a READ names: which objects, in which order, which
//! IIN indices, and their bits

use scursor::WriteCursor;

use crate::app::parse::range::Range;
use crate::app::{Iin, Iin1, Iin2, Timestamp};
use crate::outstation::database::details::WriteProgress;
use crate::outstation::tests::harness::{g50v1, g80v1};

use super::{DeviceHeader, DeviceObjects, DeviceRequest};

const NONE: Iin2 = Iin2::new(0);
const PE: Iin2 = Iin2::PARAMETER_ERROR;

/// IIN1 0x82 (indices 1 and 7) and IIN2 0x35 (indices 8, 10, 12 and 13), so the first bit past
/// index 12 is set
const IIN: Iin = Iin::new(Iin1::new(0x82), Iin2::new(0x35));

/// 48-bit time, distinct in each byte
const TIME: u64 = 0x0000_0605_0403_0201;

/// The request of READ `headers` and its IIN2
fn request(headers: &[DeviceHeader]) -> (DeviceRequest, Iin2) {
    let mut request = DeviceRequest::default();
    let mut iin2 = Iin2::default();
    for header in headers {
        iin2 |= request.add(*header);
    }
    (request, iin2)
}

/// A g80v1 header with a range
fn iin_header(start: u16, stop: u16) -> DeviceHeader {
    DeviceHeader::Iin(Range::from(start, stop).unwrap())
}

/// The IIN2 of READ headers of g80v1 with the `ranges`, in that order, and their objects, written
/// after one other byte of a fragment, which they leave clear, and filled with the bits of `iin`
fn objects(ranges: &[(u16, u16)], iin: Iin) -> (Iin2, Vec<u8>) {
    let headers: Vec<_> = ranges
        .iter()
        .map(|(start, stop)| iin_header(*start, *stop))
        .collect();
    let (request, iin2) = request(&headers);
    (iin2, write(request.objects(None), iin))
}

/// `device` written whole after one other byte of a fragment, which it leaves clear, with its
/// g80v1 objects filled with the bits of `iin`
fn write(mut device: DeviceObjects, iin: Iin) -> Vec<u8> {
    let mut buffer = [0; 64];
    let mut cursor = WriteCursor::new(&mut buffer);
    cursor.write_u8(0xAA).unwrap();
    let (progress, written) = device.write(&mut cursor);
    assert_eq!(progress, WriteProgress::Complete);
    assert_eq!(device, DeviceObjects::default());
    let len = cursor.position();
    if let Some(written) = written {
        written.fill(&mut buffer[..len], iin).unwrap();
    }
    assert_eq!(buffer[0], 0xAA);
    buffer[1..len].to_vec()
}

/// Catches `<` for `<=` at the last index, 15 (dropping it, or reporting 16), a range partly past
/// it dropped whole instead of reported up to it, and a missing or spurious IIN2.2
#[test]
fn indices_past_15_are_left_out_with_a_parameter_error() {
    let all = g80v1(0, 15, &[0x82, 0x35]);
    let cases: [((u16, u16), Iin2, Vec<u8>); 7] = [
        ((0, 15), NONE, all.clone()),
        ((0, 16), PE, all),
        ((15, 15), NONE, g80v1(15, 15, &[0])),
        ((13, 15), NONE, g80v1(13, 15, &[0x01])),
        ((13, 16), PE, g80v1(13, 15, &[0x01])),
        ((16, 16), PE, vec![]),
        ((8, 300), PE, g80v1(8, 15, &[0x35])),
    ];
    for ((start, stop), iin2, bytes) in cases {
        assert_eq!(
            objects(&[(start, stop)], IIN),
            (iin2, bytes),
            "{start}..={stop}"
        );
    }
}

/// Catches the last range replacing the others, runs written in request order, overlapping or
/// adjacent ranges written as several objects or with an index twice, the gap between disjoint
/// ranges filled, and a repeat treated as an error
#[test]
fn ranges_report_their_union_as_ascending_runs() {
    assert_eq!(
        objects(&[(0, 5), (3, 9)], IIN),
        (NONE, g80v1(0, 9, &[0x82, 0x01]))
    );
    assert_eq!(
        objects(&[(4, 7), (0, 3)], IIN),
        (NONE, g80v1(0, 7, &[0x82]))
    );
    assert_eq!(
        objects(&[(7, 7), (7, 7)], IIN),
        (NONE, g80v1(7, 7, &[0x01]))
    );
    assert_eq!(
        objects(&[(8, 9), (1, 2)], IIN),
        (NONE, [g80v1(1, 2, &[0x01]), g80v1(8, 9, &[0x01])].concat())
    );
    assert_eq!(
        objects(&[(12, 15), (0, 0), (8, 10)], IIN),
        (
            NONE,
            [
                g80v1(0, 0, &[0]),
                g80v1(8, 10, &[0x05]),
                g80v1(12, 15, &[0x03]),
            ]
            .concat()
        )
    );
}

/// Catches bits shifted from index 0 instead of the run's start, IIN1 and IIN2 swapped, the
/// bits past the stop left in the unused bits of the last byte, and a byte too many or too few
/// at eight and nine bits
#[test]
fn bits_are_packed_from_the_start_of_each_run() {
    let cases = [
        ((0, 15), g80v1(0, 15, &[0x82, 0x35])),
        ((4, 11), g80v1(4, 11, &[0x58])),
        ((4, 12), g80v1(4, 12, &[0x58, 0x01])),
        ((7, 8), g80v1(7, 8, &[0x03])),
    ];
    for ((start, stop), bytes) in cases {
        assert_eq!(
            objects(&[(start, stop)], IIN),
            (NONE, bytes),
            "{start}..={stop}"
        );
    }
}

/// Catches objects written when the READ named none, which a response without g80v1 would carry
#[test]
fn nothing_is_written_without_a_range() {
    assert_eq!(objects(&[], IIN), (NONE, vec![]));
}

/// Catches the g80v1 objects written ahead of the time, their fill position taken before the time
/// was written, which would overwrite it, a time written without a clock (as zero), and a repeated
/// g50v1 header written twice or answered with an error
#[test]
fn the_time_goes_first_and_only_with_a_clock() {
    let headers = [DeviceHeader::Time, iin_header(0, 7), DeviceHeader::Time];
    let (asked, iin2) = request(&headers);
    assert_eq!(iin2, NONE);
    assert!(asked.time());

    let time = Timestamp::new(TIME);
    assert_eq!(
        write(asked.objects(Some(time)), IIN),
        [g50v1(TIME), g80v1(0, 7, &[0x82])].concat()
    );
    assert_eq!(write(asked.objects(None), IIN), g80v1(0, 7, &[0x82]));
    assert_eq!(
        write(request(&[DeviceHeader::Time]).0.objects(Some(time)), IIN),
        g50v1(TIME)
    );
}

/// Catches the time written on its own when the IIN objects after it don't fit, which a READ
/// would then lose, or carry twice, when the next fragment writes the rest
#[test]
fn the_time_and_the_iin_objects_go_in_the_same_fragment() {
    let (asked, _) = request(&[DeviceHeader::Time, iin_header(0, 7)]);
    let objects = asked.objects(Some(Timestamp::new(TIME)));
    let mut device = objects;

    // room for the 10 bytes of the time, but not the 6 of the g80v1 object after it
    let mut buffer = [0; 15];
    let mut cursor = WriteCursor::new(&mut buffer);
    assert_eq!(device.write(&mut cursor), (WriteProgress::Partial, None));
    assert_eq!(cursor.position(), 0);
    assert_eq!(device, objects);

    assert_eq!(
        write(device, IIN),
        [g50v1(TIME), g80v1(0, 7, &[0x82])].concat()
    );
}
