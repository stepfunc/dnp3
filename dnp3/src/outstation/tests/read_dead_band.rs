// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::outstation::database::{Add, AnalogDeadband, AnalogInputConfig, EventClass};
use crate::outstation::tests::harness::*;

fn config(deadband: f64) -> AnalogInputConfig {
    AnalogInputConfig {
        deadband: AnalogDeadband::new(deadband).unwrap(),
        ..Default::default()
    }
}

#[tokio::test]
async fn read_g34_v1() {
    let mut harness = new_harness(get_default_config());

    harness
        .handle
        .database
        .transaction(|db| db.add(7, Some(EventClass::Class1), config(42.0)));

    harness
        .test_request_response(
            &[0xC0, 0x01, 0x22, 0x01, 0x06],
            &[
                0xC0, 0x81, 0x80, 0x00, 0x22, 0x01, 0x01, 0x07, 0x00, 0x07, 0x00, 0x2A, 0x00,
            ],
        )
        .await;
}

#[tokio::test]
async fn read_g34_v1_by_range() {
    let mut harness = new_harness(get_default_config());

    harness
        .handle
        .database
        .transaction(|db| db.add(7, Some(EventClass::Class1), config(42.0)));

    harness
        .test_request_response(
            &[0xC0, 0x01, 0x22, 0x01, 0x00, 0x07, 0x07],
            &[
                0xC0, 0x81, 0x80, 0x00, 0x22, 0x01, 0x01, 0x07, 0x00, 0x07, 0x00, 0x2A, 0x00,
            ],
        )
        .await;
}

#[tokio::test]
async fn read_g34_v1_no_objects() {
    let mut harness = new_harness(get_default_config());

    // no analog inputs, so IIN2.1 (OBJECT_UNKNOWN)
    harness
        .test_request_response(&[0xC0, 0x01, 0x22, 0x01, 0x06], &[0xC0, 0x81, 0x80, 0x02])
        .await;
}

#[tokio::test]
async fn read_g34_v1_by_range_past_the_last_point() {
    let mut harness = new_harness(get_default_config());

    harness
        .handle
        .database
        .transaction(|db| db.add(7, Some(EventClass::Class1), config(42.0)));

    // 7 to 8, so IIN2.2 (PARAMETER_ERROR) with the value for 7
    harness
        .test_request_response(
            &[0xC0, 0x01, 0x22, 0x01, 0x00, 0x07, 0x08],
            &[
                0xC0, 0x81, 0x80, 0x04, 0x22, 0x01, 0x01, 0x07, 0x00, 0x07, 0x00, 0x2A, 0x00,
            ],
        )
        .await;
}

#[tokio::test]
async fn read_g34_v1_by_range_without_installed_points() {
    let mut harness = new_harness(get_default_config());

    harness
        .handle
        .database
        .transaction(|db| db.add(7, Some(EventClass::Class1), config(42.0)));

    // 8 to 9, so IIN2.2 (PARAMETER_ERROR) with no values
    harness
        .test_request_response(
            &[0xC0, 0x01, 0x22, 0x01, 0x00, 0x08, 0x09],
            &[0xC0, 0x81, 0x80, 0x04],
        )
        .await;
}

#[tokio::test]
async fn read_g34_v1_overflow() {
    let mut harness = new_harness(get_default_config());

    harness
        .handle
        .database
        .transaction(|db| db.add(7, Some(EventClass::Class1), config(1000000.0)));

    harness
        .test_request_response(
            &[0xC0, 0x01, 0x22, 0x01, 0x06],
            &[
                0xC0, 0x81, 0x80, 0x00, 0x22, 0x01, 0x01, 0x07, 0x00, 0x07, 0x00, 0xFF, 0xFF,
            ],
        )
        .await;
}

#[tokio::test]
async fn read_g34_v2() {
    let mut harness = new_harness(get_default_config());

    harness
        .handle
        .database
        .transaction(|db| db.add(7, Some(EventClass::Class1), config(42.0)));

    harness
        .test_request_response(
            &[0xC0, 0x01, 0x22, 0x02, 0x06],
            &[
                0xC0, 0x81, 0x80, 0x00, 0x22, 0x02, 0x01, 0x07, 0x00, 0x07, 0x00, 0x2A, 0x00, 0x00,
                0x00,
            ],
        )
        .await;
}

#[tokio::test]
async fn read_g34_v2_overflow() {
    let mut harness = new_harness(get_default_config());

    harness
        .handle
        .database
        .transaction(|db| db.add(7, Some(EventClass::Class1), config(5_000_000_000.0)));

    harness
        .test_request_response(
            &[0xC0, 0x01, 0x22, 0x02, 0x06],
            &[
                0xC0, 0x81, 0x80, 0x00, 0x22, 0x02, 0x01, 0x07, 0x00, 0x07, 0x00, 0xFF, 0xFF, 0xFF,
                0xFF,
            ],
        )
        .await;
}

#[tokio::test]
async fn read_g34_v3() {
    let mut harness = new_harness(get_default_config());

    harness
        .handle
        .database
        .transaction(|db| db.add(7, Some(EventClass::Class1), AnalogInputConfig::default()));

    harness
        .test_request_response(
            &[0xC0, 0x01, 0x22, 0x03, 0x06],
            &[
                0xC0, 0x81, 0x80, 0x00, 0x22, 0x03, 0x01, 0x07, 0x00, 0x07, 0x00, 0x00, 0x00, 0x00,
                0x00,
            ],
        )
        .await;
}

#[tokio::test]
async fn read_infinite_deadband_is_infinity_in_g34v3_and_saturates_the_integers() {
    let mut harness = new_harness(get_default_config());

    harness
        .handle
        .database
        .transaction(|db| db.add(7, Some(EventClass::Class1), config(f64::INFINITY)));

    // g34v1 saturates at u16::MAX
    harness
        .test_request_response(
            &[0xC0, 0x01, 0x22, 0x01, 0x06],
            &[
                0xC0, 0x81, 0x80, 0x00, 0x22, 0x01, 0x01, 0x07, 0x00, 0x07, 0x00, 0xFF, 0xFF,
            ],
        )
        .await;

    // g34v2 saturates at u32::MAX
    harness
        .test_request_response(
            &[0xC1, 0x01, 0x22, 0x02, 0x06],
            &[
                0xC1, 0x81, 0x80, 0x00, 0x22, 0x02, 0x01, 0x07, 0x00, 0x07, 0x00, 0xFF, 0xFF, 0xFF,
                0xFF,
            ],
        )
        .await;

    // g34v3 is infinity
    harness
        .test_request_response(
            &[0xC2, 0x01, 0x22, 0x03, 0x06],
            &[
                0xC2, 0x81, 0x80, 0x00, 0x22, 0x03, 0x01, 0x07, 0x00, 0x07, 0x00, 0x00, 0x00, 0x80,
                0x7F,
            ],
        )
        .await;
}

#[tokio::test]
async fn read_g34_v0() {
    let mut harness = new_harness(get_default_config());

    harness
        .handle
        .database
        .transaction(|db| db.add(7, Some(EventClass::Class1), AnalogInputConfig::default()));

    harness
        .test_request_response(
            &[0xC0, 0x01, 0x22, 0x00, 0x06],
            &[
                0xC0, 0x81, 0x80, 0x00, 0x22, 0x03, 0x01, 0x07, 0x00, 0x07, 0x00, 0x00, 0x00, 0x00,
                0x00,
            ],
        )
        .await;
}

/// the forms of the request header each READ of g34 is sent with: all objects, then 1-byte and
/// 2-byte start-stop over indices 7 to 8
const READ_QUALIFIERS: [&[u8]; 3] = [
    &[0x06],
    &[0x00, 0x07, 0x08],
    &[0x01, 0x07, 0x00, 0x08, 0x00],
];

#[tokio::test]
async fn read_g34_with_every_subset_level_4_qualifier() {
    // the variation read, and the variation and objects of the response for indices 7 and 8
    let variations: [(u8, u8, &[u8]); 4] = [
        (
            0x00,
            0x03,
            &[0x00, 0x00, 0x28, 0x42, 0x00, 0x00, 0x96, 0x43],
        ),
        (0x01, 0x01, &[0x2A, 0x00, 0x2C, 0x01]),
        (
            0x02,
            0x02,
            &[0x2A, 0x00, 0x00, 0x00, 0x2C, 0x01, 0x00, 0x00],
        ),
        (
            0x03,
            0x03,
            &[0x00, 0x00, 0x28, 0x42, 0x00, 0x00, 0x96, 0x43],
        ),
    ];

    for (read_variation, response_variation, objects) in variations {
        for qualifier in READ_QUALIFIERS {
            let mut harness = new_harness(get_default_config());
            harness.handle.database.transaction(|db| {
                db.add(7, Some(EventClass::Class1), config(42.0));
                db.add(8, Some(EventClass::Class1), config(300.0));
            });

            let mut request = vec![0xC0, 0x01, 0x22, read_variation];
            request.extend_from_slice(qualifier);
            let mut response = vec![
                0xC0,
                0x81,
                0x80,
                0x00,
                0x22,
                response_variation,
                0x01,
                0x07,
                0x00,
                0x08,
                0x00,
            ];
            response.extend_from_slice(objects);

            harness.test_request_response(&request, &response).await;
        }
    }
}
