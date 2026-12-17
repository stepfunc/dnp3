// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::*;
use crate::app::Timestamp;
use crate::outstation::database::Database;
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

// read g0v255 (list of attribute variations) for all sets with qualifier 0x06
const READ_ALL_ATTRIBUTE_LISTS: &[u8] = &[0xC0, 0x01, 0x00, 0xFF, 0x06];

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

    harness.test_request_response(READ_ALL_ATTRIBUTE_LISTS, &response);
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
                READ_ALL_ATTRIBUTE_LISTS,
                &with_objects(empty_response(0, 0), &encode_uint_attr_list(1, count)),
            );
        });
    }
}

/// The lists of every set, or of a range of sets, continue in the next fragment. Catches a range
/// of sets whose later sets are lost when the response continues, and a range read as every set
#[test]
fn attribute_list_that_does_not_fit_is_moved_whole_to_the_next_fragment() {
    // g0v255 of all sets, and of sets 1 to 2 with a 1-byte start and stop, which leaves out
    // set 3, and the lists of the second fragment
    let set_2 = encode_uint_attr_list(2, 60);
    let sets_2_and_3 = [set_2.clone(), encode_uint_attr_list(3, 1)].concat();
    let requests: [(&str, &[u8], Vec<u8>); 2] = [
        ("all sets", READ_ALL_ATTRIBUTE_LISTS, sets_2_and_3),
        ("sets 1 to 2", &[0xC0, 0x01, 0x00, 0xFF, 0x00, 1, 2], set_2),
    ];
    for (case, request, second) in requests {
        named_case(case, || {
            let mut outstation = TestOutstation::new(min_fragment_config());
            let mut harness = outstation.begin();

            // each long list fits in a fragment by itself, but not both together, and the short
            // one fits with the second
            harness.transaction(|db| {
                define_uint_attrs(db, 1, 60);
                define_uint_attrs(db, 2, 60);
                define_uint_attrs(db, 3, 1);
            });

            harness.send_and_process(request);
            harness.expect_response(&with_objects(
                response_header(FIR_CON, iin1::RESTART, 0),
                &encode_uint_attr_list(1, 60),
            ));
            harness.check_events(&[Event::EnterSolicitedConfirmWait(0)]);

            harness.confirm_solicited(0, 0..0, empty_buffer_state());
            harness.expect_response(&with_objects(
                response_header(FIN | 1, iin1::RESTART, 0),
                &second,
            ));
        });
    }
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
fn attribute_read_of_all_objects_of_one_variation_sets_parameter_error() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    define_default_set(&mut harness);

    // config version, all objects, then the location in set 0
    let request = read(&[
        &[0x00, var::CONFIG_VERSION, 0x06],
        &attr_header(0, var::USER_ASSIGNED_LOCATION),
    ]);
    let location = [
        attr_header(0, var::USER_ASSIGNED_LOCATION).to_vec(),
        attr_value(VSTR, b"old"),
    ]
    .concat();
    harness.test_request_response(
        &request,
        &with_objects(empty_response(0, iin2::PARAMETER_ERROR), &location),
    );
}

/// g0v`variation` with a 1-byte start and stop
fn attr_range8(variation: u8, start: u8, stop: u8) -> [u8; 5] {
    [0x00, variation, 0x00, start, stop]
}

/// g0v`variation` with a 2-byte start and stop
fn attr_range16(variation: u8, start: u16, stop: u16) -> Vec<u8> {
    let [start_lo, start_hi] = start.to_le_bytes();
    let [stop_lo, stop_hi] = stop.to_le_bytes();
    vec![0x00, variation, 0x01, start_lo, start_hi, stop_lo, stop_hi]
}

/// the response object of unsigned integer attribute `var` that `define_uint_attrs` defines in
/// `set`
fn uint_attr(set: u8, var: u8) -> Vec<u8> {
    [attr_header(set, var).to_vec(), attr_value(UINT, &[var])].concat()
}

/// the response objects of the default set that `define_default_set` defines, in variation order
fn default_set_attrs() -> Vec<u8> {
    [
        attr_header(0, var::CONFIG_VERSION).to_vec(),
        attr_value(VSTR, b"1.0.0"),
        attr_header(0, var::USER_ASSIGNED_LOCATION).to_vec(),
        attr_value(VSTR, b"old"),
    ]
    .concat()
}

/// A range of several sets reads every attribute of each, in set order, at both widths. Catches
/// a range limited to one set, and the sets read in another order
#[test]
fn a_range_of_sets_reads_each_set_in_order() {
    let headers: [(&str, Vec<u8>); 2] = [
        (
            "1-byte",
            attr_range8(var::ALL_ATTRIBUTES_REQUEST, 0, 1).to_vec(),
        ),
        ("2-byte", attr_range16(var::ALL_ATTRIBUTES_REQUEST, 0, 1)),
    ];
    for (case, header) in headers {
        named_case(case, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            define_default_set(&mut harness);
            harness.transaction(|db| define_uint_attrs(db, 1, 2));

            let objects = [default_set_attrs(), uint_attr(1, 1), uint_attr(1, 2)].concat();
            harness.test_request_response(
                &read(&[&header]),
                &with_objects(empty_response(0, 0), &objects),
            );
        });
    }
}

/// A set of the range that isn't defined is skipped with PARAMETER_ERROR, and the sets around
/// it are read. Catches the range refused whole, or stopping at the missing set
#[test]
fn a_range_of_sets_skips_a_set_that_is_not_defined() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    define_default_set(&mut harness);
    harness.transaction(|db| define_uint_attrs(db, 2, 1));

    let objects = [default_set_attrs(), uint_attr(2, 1)].concat();
    harness.test_request_response(
        &read(&[&attr_range8(var::ALL_ATTRIBUTES_REQUEST, 0, 2)]),
        &with_objects(empty_response(0, iin2::PARAMETER_ERROR), &objects),
    );
}

/// A READ of every attribute, or of the variation list, of one set that isn't defined sets
/// PARAMETER_ERROR, as a range with such a set does. Catches the set answered with no error
#[test]
fn a_set_that_is_not_defined_sets_parameter_error() {
    for variation in [
        var::ALL_ATTRIBUTES_REQUEST,
        var::LIST_OF_ATTRIBUTE_VARIATIONS,
    ] {
        named_case(variation, || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            define_default_set(&mut harness);
            harness.test_request_response(
                &read(&[&attr_range8(variation, 5, 5)]),
                &empty_response(0, iin2::PARAMETER_ERROR),
            );
        });
    }
}

/// One attribute over every set is read where it's defined, the last set included; a defined set
/// without it sets OBJECT_UNKNOWN, and the sets that aren't defined PARAMETER_ERROR. Catches the
/// missing attribute reported as a missing set, the header refused whole, only its first match
/// read, and the walk stopping before set 255
#[test]
fn one_attribute_over_a_range_of_sets_is_read_where_it_is_defined() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    // set 0 has no g0v1
    define_default_set(&mut harness);
    harness.transaction(|db| {
        define_uint_attrs(db, 1, 1);
        define_uint_attrs(db, 255, 1);
    });

    let objects = [uint_attr(1, 1), uint_attr(255, 1)].concat();
    harness.test_request_response(
        &read(&[&attr_range8(1, 0, 255)]),
        &with_objects(
            empty_response(0, iin2::OBJECT_UNKNOWN | iin2::PARAMETER_ERROR),
            &objects,
        ),
    );
}

/// One attribute over a range that fills the selection with its first 32 sets still reports a
/// later defined set without it, and nothing else. Catches PARAMETER_ERROR set when the
/// selection fills, and the walk stopping at a full selection
#[test]
fn a_range_that_fills_the_selection_still_reports_a_later_missing_attribute() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    // g0v1 in sets 1 to 32, and set 33 with g0v2 only
    harness.transaction(|db| {
        for set in 1..=32 {
            define_uint_attrs(db, set, 1);
        }
        db.define_attr(
            AttrProp::default(),
            OwnedAttribute::new(AttrSet::new(33), 2, OwnedAttrValue::UnsignedInt(2)),
        )
        .unwrap();
    });

    let objects: Vec<u8> = (1..=32).flat_map(|set| uint_attr(set, 1)).collect();
    harness.test_request_response(
        &read(&[&attr_range8(1, 1, 33)]),
        &with_objects(empty_response(0, iin2::OBJECT_UNKNOWN), &objects),
    );
}

/// A range of more sets than one READ selects reads the first 32 and sets PARAMETER_ERROR.
/// Catches the sets past the limit dropped without an error, or the whole range refused
#[test]
fn a_range_of_more_sets_than_a_read_selects_reads_the_first_ones() {
    let mut outstation = TestOutstation::new(get_default_config());
    let mut harness = outstation.begin();
    // sets 1 to 33, one attribute each
    harness.transaction(|db| {
        for set in 1..=33 {
            define_uint_attrs(db, set, 1);
        }
    });

    let objects: Vec<u8> = (1..=32).flat_map(|set| uint_attr(set, 1)).collect();
    harness.test_request_response(
        &read(&[&attr_range8(var::ALL_ATTRIBUTES_REQUEST, 1, 33)]),
        &with_objects(empty_response(0, iin2::PARAMETER_ERROR), &objects),
    );
}

/// A range that ends past set 255, the last one, is refused whole with PARAMETER_ERROR, even when
/// it starts at a defined set. Catches its end narrowed to a set, which would read set 0
#[test]
fn a_range_past_the_last_set_sets_parameter_error() {
    for (start, stop) in [(0, 256), (256, 300)] {
        named_case(format!("{start} to {stop}"), || {
            let mut outstation = TestOutstation::new(get_default_config());
            let mut harness = outstation.begin();
            define_default_set(&mut harness);
            harness.test_request_response(
                &read(&[&attr_range16(var::ALL_ATTRIBUTES_REQUEST, start, stop)]),
                &empty_response(0, iin2::PARAMETER_ERROR),
            );
        });
    }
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
