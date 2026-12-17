// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The g80v1 objects of the ranges a READ names: which indices, in which objects, and their bits

use scursor::WriteCursor;

use crate::app::parse::range::Range;
use crate::app::{Iin, Iin1, Iin2};
use crate::outstation::database::details::WriteProgress;
use crate::outstation::tests::harness::g80v1;

use super::{DeviceHeader, DeviceObjects};

const NONE: Iin2 = Iin2::new(0);
const PE: Iin2 = Iin2::PARAMETER_ERROR;

/// IIN1 0x82 (indices 1 and 7) and IIN2 0x35 (indices 8, 10, 12 and 13), so the first bit past
/// index 12 is set
const IIN: Iin = Iin::new(Iin1::new(0x82), Iin2::new(0x35));

/// The IIN2 of READ headers of g80v1 with the `ranges`, in that order, and their objects, written
/// after one other byte of a fragment, which they leave clear, and filled with the bits of `iin`
fn objects(ranges: &[(u16, u16)], iin: Iin) -> (Iin2, Vec<u8>) {
    let mut device = DeviceObjects::default();
    let mut iin2 = Iin2::default();
    for (start, stop) in ranges {
        iin2 |= device.add(DeviceHeader::Iin(Range::from(*start, *stop).unwrap()));
    }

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
    (iin2, buffer[1..len].to_vec())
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
