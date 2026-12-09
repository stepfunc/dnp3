// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! READs of analog input dead bands (g34): each variation and qualifier, the default variation,
//! saturation of the integer variations, and the IIN of ranges with points that aren't installed

use crate::outstation::database::{Add, AnalogDeadband, AnalogInputConfig, Database, EventClass};
use crate::outstation::tests::harness::*;
use crate::util::test_support::named_case;

/// analog input `index` with `deadband`
fn add_analog(db: &mut Database, index: u16, deadband: f64) {
    db.add(
        index,
        Some(EventClass::Class1),
        AnalogInputConfig {
            deadband: AnalogDeadband::new(deadband).unwrap(),
            ..Default::default()
        },
    );
}

/// a READ of g34 with `variation`, followed by the qualifier and range bytes of `qualifier`
fn read_g34(variation: u8, qualifier: &[u8]) -> Vec<u8> {
    with_objects([0xC0, 0x01, 34, variation], qualifier)
}

/// g34 objects of `variation` for `start` to `stop`, with a 2-byte start and stop
fn g34(variation: u8, start: u16, stop: u16, values: &[u8]) -> Vec<u8> {
    let mut bytes = vec![34, variation, 0x01];
    bytes.extend(start.to_le_bytes());
    bytes.extend(stop.to_le_bytes());
    bytes.extend_from_slice(values);
    bytes
}

/// all objects, then a 1-byte and a 2-byte start and stop over indices 7 to 8
const QUALIFIERS: [(&str, &[u8]); 3] = [
    ("all objects", &[0x06]),
    ("1-byte range", &[0x00, 7, 8]),
    ("2-byte range", &[0x01, 7, 0, 8, 0]),
];

/// Each variation is read with each qualifier of subset level 4, and g34v0 is answered with g34v3
#[test]
fn reads_each_variation_with_each_qualifier() {
    // the dead bands of analog inputs 7 and 8 in each variation
    let v1 = [42u16.to_le_bytes(), 300u16.to_le_bytes()].concat();
    let v2 = [42u32.to_le_bytes(), 300u32.to_le_bytes()].concat();
    let v3 = [42f32.to_le_bytes(), 300f32.to_le_bytes()].concat();
    // (case, the variation read, the variation and values of the response)
    let variations: [(&str, u8, u8, &[u8]); 4] = [
        ("g34v0, as g34v3", 0, 3, &v3),
        ("g34v1", 1, 1, &v1),
        ("g34v2", 2, 2, &v2),
        ("g34v3", 3, 3, &v3),
    ];

    for (variation_case, read_variation, response_variation, values) in variations {
        for (qualifier_case, qualifier) in QUALIFIERS {
            named_case(format!("{variation_case}, {qualifier_case}"), || {
                let mut outstation = TestOutstation::new(get_default_config());
                let mut harness = outstation.begin();
                harness.transaction(|db| {
                    add_analog(db, 7, 42.0);
                    add_analog(db, 8, 300.0);
                });

                harness.test_request_response(
                    &read_g34(read_variation, qualifier),
                    &with_objects(empty_response(0, 0), &g34(response_variation, 7, 8, values)),
                );
            });
        }
    }
}

/// A dead band past the largest integer of g34v1 or g34v2 is read as that integer, and an
/// infinite one as infinity in g34v3
#[test]
fn integer_variations_saturate() {
    let u16_max = u16::MAX.to_le_bytes();
    let u32_max = u32::MAX.to_le_bytes();
    let infinity = f32::INFINITY.to_le_bytes();
    // (case, the dead band, the variation, its value)
    let cases: [(&str, f64, u8, &[u8]); 5] = [
        ("g34v1 of 1e6", 1_000_000.0, 1, &u16_max),
        ("g34v2 of 5e9", 5_000_000_000.0, 2, &u32_max),
        ("g34v1 of infinity", f64::INFINITY, 1, &u16_max),
        ("g34v2 of infinity", f64::INFINITY, 2, &u32_max),
        ("g34v3 of infinity", f64::INFINITY, 3, &infinity),
    ];

    for (case, deadband, variation, value) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(|db| add_analog(db, 7, deadband));

            harness.test_request_response(
                &read_g34(variation, &[0x06]),
                &with_objects(empty_response(0, 0), &g34(variation, 7, 7, value)),
            );
        });
    }
}

/// With no analog inputs, a READ of all g34 sets OBJECT_UNKNOWN, and a range with indices that
/// aren't installed sets PARAMETER_ERROR, with the values of those that are
#[test]
fn reads_of_points_that_are_not_installed_set_an_error() {
    let g34v1_of_7 = g34(1, 7, 7, &42u16.to_le_bytes());
    // (case, whether analog input 7 is installed, the qualifier of a g34v1 READ, the response)
    let cases: [(&str, bool, &[u8], Vec<u8>); 3] = [
        (
            "all objects of none",
            false,
            &[0x06],
            empty_response(0, iin2::OBJECT_UNKNOWN).to_vec(),
        ),
        (
            "a range past the last point",
            true,
            &[0x00, 7, 8],
            with_objects(empty_response(0, iin2::PARAMETER_ERROR), &g34v1_of_7),
        ),
        (
            "a range without installed points",
            true,
            &[0x00, 8, 9],
            empty_response(0, iin2::PARAMETER_ERROR).to_vec(),
        ),
    ];

    for (case, installed, qualifier, response) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            if installed {
                harness.transaction(|db| add_analog(db, 7, 42.0));
            }

            harness.test_request_response(&read_g34(1, qualifier), &response);
        });
    }
}
