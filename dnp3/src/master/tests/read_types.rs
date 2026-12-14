// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A read with its own handler, requested through the handle

use crate::master::tests::harness::link::{fragment, LinkHarness, OUTSTATION};
use crate::master::tests::harness::requests::{class_0, class_0_request, response_with_data};
use crate::master::tests::harness::{ReadEvent, ReadEventHandler, TestApp};
use crate::master::ReadType;
use crate::util::test_support::{quiet, watchdog};

// catches a read with its own handler whose response also, or only, reaches the association's
// handler, or is reported as another kind of read, and a handler the handle or the driver drops, so
// the response reaches the association's handler instead, or doesn't return. On the Tokio driver,
// since the handle and the driver choose the request the core makes
#[tokio::test(start_paused = true)]
async fn single_read_with_custom_handler_reports_single_poll_to_that_handler_only() {
    watchdog(async {
        let app = TestApp::new();
        let mut app_events = app.read_events();
        let mut harness = LinkHarness::with_association(quiet(), app).await;

        let handler = ReadEventHandler::new();
        let association = harness.association.clone();
        let read = tokio::spawn(async move { association.read_with(class_0(), handler).await });
        harness.expect_request(0, &class_0_request(0)).await;
        harness
            .read(&fragment(OUTSTATION, &response_with_data(0)))
            .await;

        let handler = read.await.unwrap().unwrap();
        assert_eq!(
            handler.events().pop(),
            [
                ReadEvent::BeginFragment(ReadType::SinglePoll),
                ReadEvent::AnalogInput,
                ReadEvent::EndFragment(ReadType::SinglePoll),
            ]
        );
        assert_eq!(app_events.pop(), []);
    })
    .await;
}
