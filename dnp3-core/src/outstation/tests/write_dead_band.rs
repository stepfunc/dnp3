// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! WRITEs of analog input deadbands (g34): what the application is told, what the database keeps,
//! which a READ of g34 shows, and the values rejected with PARAMETER_ERROR

use crate::outstation::database::{Add, AnalogDeadband, AnalogInputConfig, EventClass};
use crate::outstation::tests::harness::*;
use crate::util::test_support::named_case;

/// a session of `outstation` with an analog input at each of `indices`, whose deadband is
/// `deadband`
fn harness_with_analog_inputs<'a>(
    outstation: &'a mut TestOutstation,
    indices: &[u16],
    deadband: f64,
) -> CoreHarness<'a> {
    let mut harness = outstation.begin();
    let config = AnalogInputConfig {
        deadband: AnalogDeadband::new(deadband).unwrap(),
        ..Default::default()
    };
    harness.transaction(|db| {
        for &index in indices {
            db.add(index, Some(EventClass::Class1), config);
        }
    });
    harness
}

/// WRITE g34v3 at index 3, with a 1-byte count and index
fn write_g34_var3(value: f32) -> Vec<u8> {
    with_objects(
        [0xC0, 0x02, 0x22, 0x03, 0x17, 0x01, 0x03],
        &value.to_le_bytes(),
    )
}

/// g34v3 with a 2-byte start and stop, from `start`, with `values`
fn g34v3_range(start: u16, values: &[f32]) -> Vec<u8> {
    let count = u16::try_from(values.len()).unwrap();
    let stop = start
        .checked_add(count)
        .and_then(|end| end.checked_sub(1))
        .unwrap();
    let mut objects = vec![0x22, 0x03, 0x01];
    objects.extend(start.to_le_bytes());
    objects.extend(stop.to_le_bytes());
    for value in values {
        objects.extend(value.to_le_bytes());
    }
    objects
}

/// READ g34 `variation` with sequence number 1, and expect `objects` in a response without errors
fn read_g34(harness: &mut CoreHarness, variation: u8, objects: &[u8]) {
    harness.test_request_response(
        &[0xC1, 0x01, 0x22, variation, 0x06],
        &with_objects(empty_response(1, 0), objects),
    );
}

/// the deadband calls of a WRITE that sets each (index, deadband) of `written`
fn dead_bands_written(written: &[(u16, f64)]) -> Vec<Event> {
    let mut events = vec![Event::BeginWriteDeadBands];
    events.extend(written.iter().map(|&(i, d)| Event::WriteDeadBand(i, d)));
    events.push(Event::EndWriteDeadBands);
    events
}

/// the objects of a WRITE of a g34 variation for indices 3 and 4, and the deadbands they set
struct DeadBandObjects {
    variation: u8,
    first: &'static [u8],
    second: &'static [u8],
    deadbands: [f64; 2],
}

impl DeadBandObjects {
    /// the WRITE with each qualifier that Subset Level 4 requires
    fn requests(&self) -> [(&'static str, Vec<u8>); 4] {
        let with_header = |header: &[u8], first_prefix: &[u8], second_prefix: &[u8]| {
            let mut request = vec![0xC0, 0x02, 0x22, self.variation];
            request.extend_from_slice(header);
            request.extend_from_slice(first_prefix);
            request.extend_from_slice(self.first);
            request.extend_from_slice(second_prefix);
            request.extend_from_slice(self.second);
            request
        };

        [
            (
                "1-byte start-stop",
                with_header(&[0x00, 0x03, 0x04], &[], &[]),
            ),
            (
                "2-byte start-stop",
                with_header(&[0x01, 0x03, 0x00, 0x04, 0x00], &[], &[]),
            ),
            (
                "1-byte count and prefix",
                with_header(&[0x17, 0x02], &[0x03], &[0x04]),
            ),
            (
                "2-byte count and prefix",
                with_header(&[0x28, 0x02, 0x00], &[0x03, 0x00], &[0x04, 0x00]),
            ),
        ]
    }
}

/// Each variation with each qualifier reaches the application with the decoded value for the
/// index it names, and the database keeps it, so a READ of the variation returns what was written
#[test]
fn write_g34_with_every_subset_level_4_qualifier() {
    let variations = [
        DeadBandObjects {
            variation: 0x01,
            first: &[0x0A, 0x00],
            second: &[0xCA, 0xFE],
            deadbands: [10.0, 65226.0],
        },
        DeadBandObjects {
            variation: 0x02,
            first: &[0x70, 0x11, 0x01, 0x00],
            second: &[0x01, 0x02, 0x03, 0x04],
            deadbands: [70000.0, 67305985.0],
        },
        DeadBandObjects {
            variation: 0x03,
            first: &[0x00, 0x00, 0x20, 0x40],
            second: &[0x00, 0x00, 0xA0, 0x3F],
            deadbands: [2.5, 1.25],
        },
    ];

    for objects in variations {
        for (qualifier, request) in objects.requests() {
            named_case(format!("g34v{} {qualifier}", objects.variation), || {
                let mut outstation = TestOutstation::new(get_default_config());
                let mut harness = harness_with_analog_inputs(&mut outstation, &[3, 4], 0.0);

                harness.test_request_response(&request, &empty_response(0, 0));
                harness.check_events(&dead_bands_written(&[
                    (3, objects.deadbands[0]),
                    (4, objects.deadbands[1]),
                ]));

                // a 2-byte start and stop, 3 to 4
                let mut range = vec![0x22, objects.variation, 0x01, 0x03, 0x00, 0x04, 0x00];
                range.extend_from_slice(objects.first);
                range.extend_from_slice(objects.second);
                read_g34(&mut harness, objects.variation, &range);
            });
        }
    }
}

/// g34 variations to read back, each with its value for index 3
type Reads = &'static [(u8, &'static [u8])];

/// A g34v3 value outside the deadbands the database keeps: a negative value is kept as zero, and
/// NaN is rejected, leaving the deadband as it was. The application is told of the deadband kept
#[test]
fn write_g34_var3_keeps_the_deadband_the_value_allows() {
    let subnormal = f32::from_bits(1);
    // (case, the value written, the deadband the application is told of, if any, the IIN2 of the
    // response, then each g34 variation read back with its value for index 3)
    let cases: [(&str, f32, Option<f64>, u8, Reads); 5] = [
        (
            "infinity, the maximum in the integer variations",
            f32::INFINITY,
            Some(f64::INFINITY),
            0,
            &[
                (3, &[0x00, 0x00, 0x80, 0x7F]),
                (1, &[0xFF, 0xFF]),
                (2, &[0xFF, 0xFF, 0xFF, 0xFF]),
            ],
        ),
        (
            "the smallest positive subnormal",
            subnormal,
            Some(f64::from(subnormal)),
            0,
            &[(3, &[0x01, 0x00, 0x00, 0x00])],
        ),
        ("-1, kept as zero", -1.0, Some(0.0), 0, &[(3, &[0; 4])]),
        (
            "-infinity, kept as zero",
            f32::NEG_INFINITY,
            Some(0.0),
            0,
            &[(3, &[0; 4])],
        ),
        (
            "NaN, rejected",
            f32::NAN,
            None,
            iin2::PARAMETER_ERROR,
            // 2.5, unchanged
            &[(3, &[0x00, 0x00, 0x20, 0x40])],
        ),
    ];

    for (case, value, told, iin2, reads) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = harness_with_analog_inputs(&mut outstation, &[3], 2.5);

            harness.test_request_response(&write_g34_var3(value), &empty_response(0, iin2));
            let written: Vec<_> = told.map(|deadband| (3, deadband)).into_iter().collect();
            harness.check_events(&dead_bands_written(&written));

            // a 2-byte start and stop, 3 to 3
            for &(variation, value) in reads {
                read_g34(
                    &mut harness,
                    variation,
                    &with_objects([0x22, variation, 0x01, 0x03, 0x00, 0x03, 0x00], value),
                );
            }
        });
    }
}

/// a ranged WRITE of g34v3 for indices 3 to 6, over analog inputs whose deadband is 9.0
struct RangedWrite {
    case: &'static str,
    installed: &'static [u16],
    values: [f32; 4],
    /// the deadbands the application is told of
    told: Vec<(u16, f64)>,
    /// the g34v3 objects a READ returns afterwards
    read_back: Vec<u8>,
}

/// A ranged WRITE applies each valid deadband, keeps a negative one as zero, and skips the indices
/// that aren't installed or whose value is NaN, which set PARAMETER_ERROR
#[test]
fn ranged_write_of_g34_applies_the_valid_deadbands_around_rejected_ones() {
    let subnormal = f32::from_bits(1);
    let cases = [
        RangedWrite {
            case: "index 4 not installed, NaN at index 5",
            installed: &[3, 5, 6],
            values: [1.5, 2.0, f32::NAN, 2.5],
            told: vec![(3, 1.5), (6, 2.5)],
            read_back: [g34v3_range(3, &[1.5]), g34v3_range(5, &[9.0, 2.5])].concat(),
        },
        RangedWrite {
            case: "negative values and NaN",
            installed: &[3, 4, 5, 6],
            values: [-1.0, f32::NAN, subnormal, f32::NEG_INFINITY],
            told: vec![(3, 0.0), (5, f64::from(subnormal)), (6, 0.0)],
            read_back: g34v3_range(3, &[0.0, 9.0, subnormal, 0.0]),
        },
    ];
    // a 1-byte and a 2-byte start and stop, 3 to 6
    let ranges: [(&str, &[u8]); 2] = [
        ("1-byte range", &[0x00, 0x03, 0x06]),
        ("2-byte range", &[0x01, 0x03, 0x00, 0x06, 0x00]),
    ];

    for write in &cases {
        for (width, range) in ranges {
            named_case(format!("{}, {width}", write.case), || {
                let mut outstation = TestOutstation::new(get_default_config());
                let mut harness = harness_with_analog_inputs(&mut outstation, write.installed, 9.0);

                let mut request = vec![0xC0, 0x02, 0x22, 0x03];
                request.extend_from_slice(range);
                for value in write.values {
                    request.extend(value.to_le_bytes());
                }
                harness.test_request_response(&request, &empty_response(0, iin2::PARAMETER_ERROR));
                harness.check_events(&dead_bands_written(&write.told));

                read_g34(&mut harness, 3, &write.read_back);
            });
        }
    }
}

/// A g34 header with a count of zero writes no deadbands, so it makes no callbacks, and the header
/// after it is written as usual
#[test]
fn g34_header_with_a_count_of_zero_makes_no_callbacks() {
    // g34v3 at index 3 with a 1-byte count and index: 2.5
    let one: &[u8] = &[0x22, 0x03, 0x17, 0x01, 0x03, 0x00, 0x00, 0x20, 0x40];
    let empty: [(&str, &[u8]); 2] = [
        ("1-byte count and prefix", &[0x22, 0x03, 0x17, 0x00]),
        ("2-byte count and prefix", &[0x22, 0x03, 0x28, 0x00, 0x00]),
    ];

    for (qualifier, empty) in empty {
        named_case(qualifier, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = harness_with_analog_inputs(&mut outstation, &[3], 9.0);

            harness.test_request_response(
                &[&[0xC0, 0x02], empty, one].concat(),
                &empty_response(0, 0),
            );
            harness.check_events(&dead_bands_written(&[(3, 2.5)]));
            harness.check_no_events();
        });
    }
}
