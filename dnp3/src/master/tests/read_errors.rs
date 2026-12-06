// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The master's own parse options

use crate::link::LinkErrorMode;
use crate::master::tests::harness::link::{fragment, master_config, LinkHarness, OUTSTATION};
use crate::master::tests::harness::requests::{class_0, class_0_request, empty_response, response};
use crate::master::tests::harness::TestApp;
use crate::master::{TaskError, TaskErrorKind};
use crate::util::test_support::watchdog;

// catches a master that parses as a process-wide setting or another master's says, not its own,
// or whose setting the first response it parses uses up. On the Tokio driver, which gives the
// core the master's parse options. Which parse error fails the read is the core's to check
#[tokio::test(start_paused = true)]
async fn a_master_parses_zero_length_strings_only_if_its_config_says_to() {
    watchdog(async {
        for (parse, expected) in [(true, Ok(())), (false, Err(TaskErrorKind::BadResponse))] {
            let config = master_config().parse_zero_length_strings(parse);
            let mut harness =
                LinkHarness::create(config, LinkErrorMode::Discard, TestApp::new()).await;

            assert_eq!(read_class_0(&mut harness, 0, empty_response).await, Ok(()));
            let result = read_class_0(&mut harness, 1, zero_length_string_response).await;
            assert_eq!(result.map_err(|err| err.kind()), expected, "{parse}");
        }
    })
    .await;
}

/// Read class 0 through the association's handle, expecting its request as the master's fragment
/// number `seq`, with that transport and application sequence, and answering it with the response
/// `respond` gives for the sequence
async fn read_class_0<F: FnOnce(u8) -> Vec<u8>>(
    harness: &mut LinkHarness,
    seq: u8,
    respond: F,
) -> Result<(), TaskError> {
    let association = harness.association.clone();
    let read = tokio::spawn(async move { association.read(class_0()).await });
    harness.expect_request(seq, &class_0_request(seq)).await;
    harness.read(&fragment(OUTSTATION, &respond(seq))).await;
    read.await.unwrap()
}

/// A response with a zero-length octet string, as g110v0 with indexes 0 to 0
fn zero_length_string_response(seq: u8) -> Vec<u8> {
    response(0xC0 | seq, [0, 0], &[110, 0, 0x00, 0, 0])
}
