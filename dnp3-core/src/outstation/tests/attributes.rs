// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::*;
use crate::app::{BufferSize, Timestamp};
use crate::outstation::database::{Add, BinaryInputConfig, Database};
use crate::outstation::tests::harness::*;
use crate::util::test_support::named_case;

#[test]
fn attribute_values_of_255_bytes_are_defined_and_read_back() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    let serial = "S".repeat(255);

    harness.transaction(|db| {
        db.define_attr(
            AttrProp::default(),
            StringAttr::DeviceSerialNumber.with_value(serial.as_str()),
        )
        .unwrap();
        db.define_attr(
            AttrProp::default(),
            OwnedAttribute::new(
                AttrSet::new(1),
                1,
                OwnedAttrValue::OctetString(vec![0xAA; 255]),
            ),
        )
        .unwrap();
        db.define_attr(
            AttrProp::default(),
            OwnedAttribute::new(
                AttrSet::new(1),
                2,
                OwnedAttrValue::BitString(vec![0xBB; 255]),
            ),
        )
        .unwrap();
    });

    let mut response = empty_response(0, 0).to_vec();
    response.extend(encode_string(var::DEVICE_SERIAL_NUMBER, &serial));
    // g0v1, set 1, octet string, 255 bytes
    response.extend([0x00, 0x01, 0x00, 0x01, 0x01, 0x05, 0xFF]);
    response.extend([0xAA; 255]);
    // g0v2, set 1, bit string, 255 bytes
    response.extend([0x00, 0x02, 0x00, 0x01, 0x01, 0x06, 0xFF]);
    response.extend([0xBB; 255]);

    harness.test_request_response(&read(&[header::ALL_ATTRIBUTES]), &response);
}

/// define `count` unsigned integer attributes, variations 1..=count, in `set`
fn define_uint_attrs(db: &mut Database, set: u8, count: u8) {
    for var in 1..=count {
        db.define_attr(
            AttrProp::default(),
            OwnedAttribute::new(
                AttrSet::new(set),
                var,
                OwnedAttrValue::UnsignedInt(var.into()),
            ),
        )
        .unwrap();
    }
}

/// expected encoding of the variation list for a set of unsigned integer attributes
fn encode_uint_attr_list(set: u8, count: u8) -> Vec<u8> {
    let mut bytes = vec![0x00, 0xFF, 0x00, set, set];
    let len = usize::from(count) * 2;
    match u8::try_from(len) {
        Ok(len) => bytes.extend([254, len]),
        Err(_) => bytes.extend([255, u8::try_from(len.checked_sub(256).unwrap()).unwrap()]),
    }
    for var in 1..=count {
        bytes.extend([var, 0x00]);
    }
    bytes
}

#[test]
fn reads_list_of_attribute_variations() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    harness.transaction(|db| {
        db.define_attr(
            AttrProp::writable(),
            StringAttr::UserAssignedLocation.with_value("Bend"),
        )
        .unwrap();
        db.define_attr(
            AttrProp::default(),
            StringAttr::ConfigVersion.with_value("1.0.0"),
        )
        .unwrap();
    });

    let response = [
        0xC0,
        0x81,
        0x80,
        0x00,
        // g0v255, 1-byte start/stop, set 0
        0x00,
        0xFF,
        0x00,
        0x00,
        0x00,
        // attribute list, 4 bytes
        254,
        4,
        // variations in ascending order with their properties
        var::CONFIG_VERSION,
        0x00,
        var::USER_ASSIGNED_LOCATION,
        0x01,
    ];

    harness.test_request_response(&read(&[header::ALL_ATTRIBUTE_LISTS]), &response);
}

#[test]
fn reads_extended_and_maximum_lists_of_attribute_variations() {
    // 200 variations take 400 bytes, which needs the extended list encoding, and 253 are every
    // non-reserved variation in a set
    for count in [200, 253] {
        named_case(format!("{count} variations"), || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(|db| define_uint_attrs(db, 1, count));

            harness.test_request_response(
                &read(&[header::ALL_ATTRIBUTE_LISTS]),
                &with_objects(empty_response(0, 0), &encode_uint_attr_list(1, count)),
            );
        });
    }
}

#[test]
fn attribute_list_that_does_not_fit_is_moved_whole_to_the_next_fragment() {
    let mut config = get_default_config();
    config.session.solicited_buffer_size = BufferSize::min();
    let mut outstation = TestOutstation::new(config);
    let mut harness = outstation.begin();

    // each list fits in a fragment by itself, but not both together
    harness.transaction(|db| {
        define_uint_attrs(db, 1, 60);
        define_uint_attrs(db, 2, 60);
    });

    harness.send_and_process(&read(&[header::ALL_ATTRIBUTE_LISTS]));
    harness.expect_response(&with_objects(
        response_header(FIR_CON, iin1::RESTART, 0),
        &encode_uint_attr_list(1, 60),
    ));
    harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

    harness.confirm_solicited(0, 0..0, empty_buffer_state());
    harness.expect_response(&with_objects(
        response_header(FIN | 1, iin1::RESTART, 0),
        &encode_uint_attr_list(2, 60),
    ));
}

#[test]
fn writes_attribute_with_one_and_two_byte_ranges() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();

    harness.transaction(|db| {
        db.define_attr(
            AttrProp::writable(),
            StringAttr::UserAssignedLocation.with_value("old"),
        )
        .unwrap();
    });
    let written = [Event::WriteDeviceAttr(
        AttrSet::Default,
        var::USER_ASSIGNED_LOCATION,
    )];

    harness.test_request_response(
        &write_attr(0, 0, var::USER_ASSIGNED_LOCATION, VSTR, b"one"),
        &empty_response(0, 0),
    );
    harness.check_events(&written);
    harness.test_request_response(
        &read_attr(1, 0, var::USER_ASSIGNED_LOCATION),
        &attr_response(1, 0, var::USER_ASSIGNED_LOCATION, VSTR, b"one"),
    );

    // write g0v245 in the default set with a 2-byte start/stop
    let two_byte_range = [
        0xC2,
        0x02,
        0x00,
        var::USER_ASSIGNED_LOCATION,
        0x01,
        0x00,
        0x00,
        0x00,
        0x00,
        VSTR,
        3,
        b't',
        b'w',
        b'o',
    ];
    harness.test_request_response(&two_byte_range, &empty_response(2, 0));
    harness.check_events(&written);
    harness.test_request_response(
        &read_attr(3, 0, var::USER_ASSIGNED_LOCATION),
        &attr_response(3, 0, var::USER_ASSIGNED_LOCATION, VSTR, b"two"),
    );
}

/// A READ of an attribute variation with all objects, which only g0v254 and g0v255 may use, sets
/// PARAMETER_ERROR and the header after it is still answered. Catches a variation read in every
/// set, and a READ that stops at the header
#[test]
fn attribute_read_of_all_objects_sets_parameter_error() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    define_default_set(&mut harness);

    // the config version with all objects, then the location in set 0
    let request = read(&[
        &[0x00, var::CONFIG_VERSION, 0x06],
        &attr_header(0, var::USER_ASSIGNED_LOCATION),
    ]);
    harness.test_request_response(
        &request,
        &with_objects(
            empty_response(0, iin2::PARAMETER_ERROR),
            &encode_string(var::USER_ASSIGNED_LOCATION, "old"),
        ),
    );
}

/// READ of a variation of the sets `first` to `last`, with a 1-byte start and stop
fn read_sets(seq: u8, variation: u8, first: u8, last: u8) -> [u8; 7] {
    [0xC0 | seq, 0x01, 0x00, variation, 0x00, first, last]
}

/// expected encoding of the attributes `define_uint_attrs` defines in a set
fn encode_uint_attrs(set: u8, count: u8) -> Vec<u8> {
    (1..=count)
        .flat_map(|var| [attr_header(set, var).to_vec(), attr_value(UINT, &[var])].concat())
        .collect()
}

/// expected encoding of a READ of a variation of a set that `define_uint_attrs` defines with 2
/// attributes: every attribute, the list of variations, or the attribute
fn encode_two_attrs(variation: u8, set: u8) -> Vec<u8> {
    match variation {
        var::ALL_ATTRIBUTES_REQUEST => encode_uint_attrs(set, 2),
        var::LIST_OF_ATTRIBUTE_VARIATIONS => encode_uint_attr_list(set, 2),
        _ => [
            attr_header(set, variation).to_vec(),
            attr_value(UINT, &[variation]),
        ]
        .concat(),
    }
}

/// every attribute, the list of variations and one variation, which READ selects in each set of a
/// range
const READ_VARIATIONS: [(&str, u8); 3] = [
    ("every attribute", var::ALL_ATTRIBUTES_REQUEST),
    ("list of variations", var::LIST_OF_ATTRIBUTE_VARIATIONS),
    ("one variation", 2),
];

/// A READ of a range of sets reports each set of it, in order. Catches a range read as its first
/// set or its last, a walk that leaves out either end, and sets reported out of order
#[test]
fn read_of_a_range_of_sets_reports_each_set_in_order() {
    for (case, variation) in READ_VARIATIONS {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(|db| {
                for set in 1..=3 {
                    define_uint_attrs(db, set, 2);
                }
            });

            let objects: Vec<u8> = (1..=3)
                .flat_map(|set| encode_two_attrs(variation, set))
                .collect();
            harness.test_request_response(
                &read_sets(0, variation, 1, 3),
                &with_objects(empty_response(0, 0), &objects),
            );
        });
    }
}

/// A WRITE with a header of two attributes is malformed, so the valid header before it isn't
/// written either. Catches the one-attribute check moved from the parser to the WRITE, which
/// refuses that header alone, with a range or with a prefix
#[test]
fn write_of_two_attributes_in_one_header_is_rejected_whole() {
    let two_sets: [&[u8]; 2] = [
        &[0x00, var::USER_ASSIGNED_LOCATION, 0x00, 0x00, 0x01],
        &[0x00, var::USER_ASSIGNED_LOCATION, 0x17, 0x02, 0x00],
    ];
    for header in two_sets {
        let mut outstation = TestOutstation::new(get_default_config());
        let mut harness = outstation.begin();
        define_default_set(&mut harness);

        let mut request = write_attr(0, 0, var::USER_ASSIGNED_LOCATION, VSTR, b"new");
        request.extend_from_slice(header);
        request.extend(attr_value(VSTR, b"aaa"));
        if header[2] == 0x17 {
            request.push(0x00);
        }
        request.extend(attr_value(VSTR, b"bbb"));
        harness.test_request_response(&request, &empty_response(0, iin2::PARAMETER_ERROR));

        expect_default_set_unchanged(&mut harness, 1);
    }
}

/// A READ of a range with undefined sets reports the defined ones and sets PARAMETER_ERROR.
/// Catches a walk that stops at an undefined set, the first one or another, an undefined set
/// passed over without the error, and every attribute or the list of variations selected in an
/// undefined set without looking
#[test]
fn read_of_a_range_with_undefined_sets_reports_the_defined_ones_with_parameter_error() {
    for (case, variation) in READ_VARIATIONS {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(|db| {
                define_uint_attrs(db, 1, 2);
                define_uint_attrs(db, 3, 2);
            });

            // sets 0, 2 and 4 are undefined
            let objects = [
                encode_two_attrs(variation, 1),
                encode_two_attrs(variation, 3),
            ]
            .concat();
            harness.test_request_response(
                &read_sets(0, variation, 0, 4),
                &with_objects(empty_response(0, iin2::PARAMETER_ERROR), &objects),
            );
        });
    }
}

/// A READ of one undefined set sets PARAMETER_ERROR, whatever the variation. Catches every
/// attribute or the list of variations selected in the set without looking, which answers with
/// no objects and no error
#[test]
fn read_of_one_undefined_set_sets_parameter_error() {
    for (case, variation) in READ_VARIATIONS {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(|db| define_uint_attrs(db, 1, 2));

            harness.test_request_response(
                &read_sets(0, variation, 5, 5),
                &empty_response(0, iin2::PARAMETER_ERROR),
            );
        });
    }
}

/// A READ of every set, 0 to 255, reports the defined ones, the last set included. Catches a walk
/// that stops before 255 and a set number that wraps past it
#[test]
fn read_of_every_set_by_range_reports_the_last_set() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        define_uint_attrs(db, 1, 2);
        define_uint_attrs(db, 255, 2);
    });

    let objects = [encode_uint_attrs(1, 2), encode_uint_attrs(255, 2)].concat();
    harness.test_request_response(
        &read_sets(0, var::ALL_ATTRIBUTES_REQUEST, 0, 255),
        &with_objects(empty_response(0, iin2::PARAMETER_ERROR), &objects),
    );
}

/// A READ selects at most 32 attribute sets: a range of 33 reports the first 32 and sets
/// PARAMETER_ERROR, and a range of 32 reports them all. Catches a cap one off either way, and a
/// refused set passed over without the error
#[test]
fn read_of_a_range_reports_at_most_32_sets() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        for set in 0..=32 {
            define_uint_attrs(db, set, 1);
        }
    });

    let objects = |last| -> Vec<u8> {
        (0..=last)
            .flat_map(|set| encode_uint_attrs(set, 1))
            .collect()
    };
    harness.test_request_response(
        &read_sets(0, 1, 0, 32),
        &with_objects(empty_response(0, iin2::PARAMETER_ERROR), &objects(31)),
    );
    harness.test_request_response(
        &read_sets(1, 1, 0, 31),
        &with_objects(empty_response(1, 0), &objects(31)),
    );
}

/// A READ of a variation over 34 sets, which the first 33 define and the last lacks, reports the
/// first 32 with PARAMETER_ERROR for the refused set and OBJECT_UNKNOWN for the last. Catches a
/// walk that stops at the first set the selection refuses
#[test]
fn read_of_a_range_past_32_sets_still_looks_at_the_rest() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        for set in 0..=32 {
            define_uint_attrs(db, set, 2);
        }
        define_uint_attrs(db, 33, 1);
    });

    let objects: Vec<u8> = (0..=31).flat_map(|set| encode_two_attrs(2, set)).collect();
    harness.test_request_response(
        &read_sets(0, 2, 0, 33),
        &with_objects(
            empty_response(0, iin2::OBJECT_UNKNOWN | iin2::PARAMETER_ERROR),
            &objects,
        ),
    );
}

/// A READ of a variation over a range of sets that some of them define and others don't reports
/// the sets that define it, with OBJECT_UNKNOWN and PARAMETER_ERROR: the range is partly supported.
/// A range where no set defines it, or one set that doesn't, gets OBJECT_UNKNOWN alone, and a range
/// where every set defines it no error. Catches a partly supported range answered with
/// OBJECT_UNKNOWN alone, PARAMETER_ERROR added whenever a set lacks the variation (even when no set
/// has it), and a range judged by its first set, its last set or both ends
#[test]
fn read_of_a_variation_that_some_sets_of_a_range_lack_sets_parameter_error() {
    const BOTH: u8 = iin2::OBJECT_UNKNOWN | iin2::PARAMETER_ERROR;
    // (case, the attributes of sets 1 to 3, the last set read from 1, the IIN2 of the response);
    // a set of 1 attribute lacks variation 2
    let cases = [
        ("lacking in the first set", [1, 2, 2], 3, BOTH),
        ("lacking in the middle set", [2, 1, 2], 3, BOTH),
        ("lacking in the last set", [2, 2, 1], 3, BOTH),
        ("defined only in the middle set", [1, 2, 1], 3, BOTH),
        ("lacking in every set", [1, 1, 1], 3, iin2::OBJECT_UNKNOWN),
        ("defined in every set", [2, 2, 2], 3, 0),
        (
            "lacking in the one set read",
            [1, 2, 2],
            1,
            iin2::OBJECT_UNKNOWN,
        ),
    ];
    for (case, counts, last, iin2) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(|db| {
                for (set, count) in (1..).zip(counts) {
                    define_uint_attrs(db, set, count);
                }
            });

            let objects: Vec<u8> = (1..=last)
                .zip(counts)
                .filter(|&(_, count)| count == 2)
                .flat_map(|(set, _)| encode_two_attrs(2, set))
                .collect();
            harness.test_request_response(
                &read_sets(0, 2, 1, last),
                &with_objects(empty_response(0, iin2), &objects),
            );
        });
    }
}

/// A READ of every attribute or the lists of variations with all objects, on an outstation that
/// defines no attribute set, sets OBJECT_UNKNOWN like a READ of any other object it has none of,
/// and the header after it is still answered. Catches the READ answered with no objects and no
/// error, and a READ that stops at the header
#[test]
fn read_of_all_attributes_without_a_set_sets_object_unknown() {
    let cases = [
        ("every attribute", header::ALL_ATTRIBUTES),
        ("lists of variations", header::ALL_ATTRIBUTE_LISTS),
    ];
    for (case, attributes) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            harness.transaction(|db| {
                db.add(0, None, BinaryInputConfig::default());
            });

            harness.test_request_response(
                &read(&[attributes, header::ALL_BINARY]),
                &with_objects(
                    empty_response(0, iin2::OBJECT_UNKNOWN),
                    &g1v2_values(0, &[RESTART_FLAG]),
                ),
            );
        });
    }
}

/// A READ of every attribute with all objects, on an outstation that defines only a private set,
/// reports that set without an error. Catches a check for no set that looks only for the default
/// set
#[test]
fn read_of_all_attributes_with_only_a_private_set_reports_it() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| define_uint_attrs(db, 1, 2));

    harness.test_request_response(
        &read(&[header::ALL_ATTRIBUTES]),
        &with_objects(empty_response(0, 0), &encode_uint_attrs(1, 2)),
    );
}

/// an attribute with a 1-byte start/stop of `set`: its group, variation, qualifier and range
fn attr_header(set: u8, variation: u8) -> [u8; 5] {
    [0x00, variation, 0x00, set, set]
}

/// the data type code, length and value of an attribute
fn attr_value(data_type: u8, value: &[u8]) -> Vec<u8> {
    let mut bytes = vec![data_type, value.len().try_into().unwrap()];
    bytes.extend_from_slice(value);
    bytes
}

/// WRITE of one attribute
fn write_attr(seq: u8, set: u8, variation: u8, data_type: u8, value: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0xC0 | seq, 0x02];
    bytes.extend(attr_header(set, variation));
    bytes.extend(attr_value(data_type, value));
    bytes
}

/// READ of one attribute
fn read_attr(seq: u8, set: u8, variation: u8) -> Vec<u8> {
    let mut bytes = vec![0xC0 | seq, 0x01];
    bytes.extend(attr_header(set, variation));
    bytes
}

/// the response to a READ of one attribute, with the restart IIN
fn attr_response(seq: u8, set: u8, variation: u8, data_type: u8, value: &[u8]) -> Vec<u8> {
    let mut bytes = empty_response(seq, 0).to_vec();
    bytes.extend(attr_header(set, variation));
    bytes.extend(attr_value(data_type, value));
    bytes
}

// attribute data type codes
const VSTR: u8 = 1;
const UINT: u8 = 2;
const INT: u8 = 3;
const FLT: u8 = 4;
const OSTR: u8 = 5;
const BSTR: u8 = 6;
const TIME: u8 = 7;

/// the default set holds a writable location "old" and a read-only config version "1.0.0"
fn define_default_set(harness: &mut CoreHarness) {
    harness.transaction(|db| {
        db.define_attr(
            AttrProp::writable(),
            StringAttr::UserAssignedLocation.with_value("old"),
        )
        .unwrap();
        db.define_attr(
            AttrProp::default(),
            StringAttr::ConfigVersion.with_value("1.0.0"),
        )
        .unwrap();
    });
}

/// READ the location and the config version, expecting the values they were defined with
fn expect_default_set_unchanged(harness: &mut CoreHarness, seq: u8) {
    harness.test_request_response(
        &read_attr(seq, 0, var::USER_ASSIGNED_LOCATION),
        &attr_response(seq, 0, var::USER_ASSIGNED_LOCATION, VSTR, b"old"),
    );
    let seq = seq.wrapping_add(1);
    harness.test_request_response(
        &read_attr(seq, 0, var::CONFIG_VERSION),
        &attr_response(seq, 0, var::CONFIG_VERSION, VSTR, b"1.0.0"),
    );
}

#[test]
fn write_that_fails_a_check_is_rejected_without_a_callback_and_keeps_the_values() {
    // (the check, the WRITE, the IIN2 of the response)
    let cases = [
        (
            "attribute isn't writable",
            write_attr(0, 0, var::CONFIG_VERSION, VSTR, b"2.0.0"),
            iin2::OBJECT_UNKNOWN,
        ),
        (
            "set isn't defined",
            write_attr(0, 5, 1, VSTR, b"new"),
            iin2::PARAMETER_ERROR,
        ),
        (
            "attribute isn't defined in a defined set",
            write_attr(0, 0, var::USER_ASSIGNED_ID, VSTR, b"new"),
            iin2::OBJECT_UNKNOWN,
        ),
        (
            "value has the wrong type for a visible string",
            write_attr(0, 0, var::USER_ASSIGNED_LOCATION, UINT, &[7]),
            iin2::PARAMETER_ERROR,
        ),
    ];

    for (case, write, iin2) in cases {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            define_default_set(&mut harness);

            harness.test_request_response(&write, &empty_response(0, iin2));

            expect_default_set_unchanged(&mut harness, 1);
        });
    }
}

/// Begin a session of `outstation` and WRITE "new" to the location with the application answering
/// as configured, expecting one validation callback
fn write_location_with_application_answer(
    outstation: &mut TestOutstation,
    accept: bool,
    defer: bool,
) -> CoreHarness<'_> {
    let mut harness = outstation.begin();
    define_default_set(&mut harness);
    {
        let mut data = harness.application_data.lock().unwrap();
        data.accept_attr_writes = accept;
        data.defer_attr_writes = defer;
    }

    let iin2 = if accept { 0 } else { iin2::PARAMETER_ERROR };
    harness.test_request_response(
        &write_attr(0, 0, var::USER_ASSIGNED_LOCATION, VSTR, b"new"),
        &empty_response(0, iin2),
    );
    harness.check_events(&[Event::WriteDeviceAttr(
        AttrSet::Default,
        var::USER_ASSIGNED_LOCATION,
    )]);
    harness
}

#[test]
fn write_of_attribute_the_application_rejects_sets_parameter_error_and_keeps_the_value() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = write_location_with_application_answer(&mut outstation, false, false);
    expect_default_set_unchanged(&mut harness, 1);
}

#[test]
fn write_of_attribute_the_application_rejects_later_sets_parameter_error_and_keeps_the_value() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = write_location_with_application_answer(&mut outstation, false, true);
    expect_default_set_unchanged(&mut harness, 1);
}

#[test]
fn write_of_attribute_the_application_accepts_later_stores_the_value() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = write_location_with_application_answer(&mut outstation, true, true);
    harness.test_request_response(
        &read_attr(1, 0, var::USER_ASSIGNED_LOCATION),
        &attr_response(1, 0, var::USER_ASSIGNED_LOCATION, VSTR, b"new"),
    );
}

/// The writable attributes of private set 1, one of each type
fn typed_attrs() -> [(u8, OwnedAttrValue); 7] {
    [
        (1, OwnedAttrValue::UnsignedInt(0)),
        (2, OwnedAttrValue::SignedInt(0)),
        (3, OwnedAttrValue::FloatingPoint(FloatType::F64(0.0))),
        (4, OwnedAttrValue::Dnp3Time(Timestamp::new(0))),
        (5, OwnedAttrValue::OctetString(vec![0x00])),
        (6, OwnedAttrValue::BitString(vec![0x00])),
        (7, OwnedAttrValue::VisibleString("old".to_string())),
    ]
}

#[test]
fn writes_of_every_attribute_type_are_stored_and_read_back_in_the_smallest_encoding() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    harness.transaction(|db| {
        for (variation, value) in typed_attrs() {
            db.define_attr(
                AttrProp::writable(),
                OwnedAttribute::new(AttrSet::new(1), variation, value),
            )
            .unwrap();
        }
    });

    // (variation, data type, written bytes, bytes read back)
    let cases: &[(u8, u8, &[u8], &[u8])] = &[
        // unsigned integers at the width boundaries: 255, 256, 65535, 65536 and u32::MAX
        (1, UINT, &[0xFF], &[0xFF]),
        (1, UINT, &[0x00, 0x01], &[0x00, 0x01]),
        (1, UINT, &[0xFF, 0xFF], &[0xFF, 0xFF]),
        (
            1,
            UINT,
            &[0x00, 0x00, 0x01, 0x00],
            &[0x00, 0x00, 0x01, 0x00],
        ),
        (
            1,
            UINT,
            &[0xFF, 0xFF, 0xFF, 0xFF],
            &[0xFF, 0xFF, 0xFF, 0xFF],
        ),
        // values written wider than they need are read back in the smallest width
        (1, UINT, &[0x01, 0x00, 0x00, 0x00], &[0x01]),
        (1, UINT, &[0xFF, 0x00], &[0xFF]),
        // signed integers at the width boundaries: 127, 128, -128, -129, 32767, 32768,
        // -32768, -32769 and i32::MIN
        (2, INT, &[0x7F], &[0x7F]),
        (2, INT, &[0x80, 0x00], &[0x80, 0x00]),
        (2, INT, &[0x80], &[0x80]),
        (2, INT, &[0x7F, 0xFF], &[0x7F, 0xFF]),
        (2, INT, &[0xFF, 0x7F], &[0xFF, 0x7F]),
        (2, INT, &[0x00, 0x80, 0x00, 0x00], &[0x00, 0x80, 0x00, 0x00]),
        (2, INT, &[0x00, 0x80], &[0x00, 0x80]),
        (2, INT, &[0xFF, 0x7F, 0xFF, 0xFF], &[0xFF, 0x7F, 0xFF, 0xFF]),
        (2, INT, &[0x00, 0x00, 0x00, 0x80], &[0x00, 0x00, 0x00, 0x80]),
        // -1 written in 4 bytes is read back in 1
        (2, INT, &[0xFF, 0xFF, 0xFF, 0xFF], &[0xFF]),
        // a single-precision float keeps its width, then a double-precision one
        (3, FLT, &1.5f32.to_le_bytes(), &1.5f32.to_le_bytes()),
        (3, FLT, &(-0.1f64).to_le_bytes(), &(-0.1f64).to_le_bytes()),
        // 48-bit times, up to the largest
        (
            4,
            TIME,
            &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06],
            &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06],
        ),
        (4, TIME, &[0xFF; 6], &[0xFF; 6]),
        (5, OSTR, &[0xDE, 0xAD, 0xBE], &[0xDE, 0xAD, 0xBE]),
        (6, BSTR, &[0xAA, 0x55], &[0xAA, 0x55]),
        (7, VSTR, b"new", b"new"),
    ];

    let mut seq: u8 = 0;
    for &(variation, data_type, written, read_back) in cases {
        harness.test_request_response(
            &write_attr(seq, 1, variation, data_type, written),
            &empty_response(seq, 0),
        );
        harness.check_events(&[Event::WriteDeviceAttr(AttrSet::new(1), variation)]);
        seq = seq.wrapping_add(1) & 0x0F;

        harness.test_request_response(
            &read_attr(seq, 1, variation),
            &attr_response(seq, 1, variation, data_type, read_back),
        );
        seq = seq.wrapping_add(1) & 0x0F;
    }
}
