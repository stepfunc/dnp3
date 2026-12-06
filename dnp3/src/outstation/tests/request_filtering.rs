// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::decode::{
    AppDecodeLevel, DecodeLevel, LinkDecodeLevel, PhysDecodeLevel, TransportDecodeLevel,
};

use super::harness::*;

/// READ class 0 with sequence 1, and the response to it
const READ_CLASS_0_SEQ_1: &[u8] = &[0xC1, 0x01, 60, 1, 0x06];
const EMPTY_RESPONSE_SEQ_1: &[u8] = &[0xC1, 0x81, 0x80, 0x00];

/// decoding off and fully on, which must not change what the outstation answers
fn decode_levels() -> [DecodeLevel; 2] {
    [
        DecodeLevel::nothing(),
        DecodeLevel::new(
            AppDecodeLevel::ObjectValues,
            TransportDecodeLevel::Payload,
            LinkDecodeLevel::Payload,
            PhysDecodeLevel::Data,
        ),
    ]
}

// catches a driver whose logging at a decode level changes what it reads or writes, such as one
// that consumes the bytes it logs
#[tokio::test]
async fn request_from_the_master_to_the_outstation_is_answered() {
    for level in decode_levels() {
        let mut harness = LinkHarness::new(config(), level);
        harness.send(&from_master(READ_CLASS_0_SEQ_1)).await;
        harness.expect_response(EMPTY_RESPONSE_SEQ_1).await;
        harness.expect_nothing();
        harness.send(&from_master(READ_CLASS_0_SEQ_0)).await;
        harness.expect_response(EMPTY_RESPONSE_SEQ_0).await;
        harness.expect_nothing();
    }
}
