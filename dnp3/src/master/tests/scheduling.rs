// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The scheduling the driver takes part in: the keep-alive period restarted by what the real link
//! and transport layers receive, and polls and associations added through the handles, timed from
//! when their messages arrive

use std::time::Duration;

use tokio::time::Instant;

use crate::app::{FunctionCode, Period};
use crate::master::tests::harness::link::{
    association_config, endpoint, fragment, header_only, segment, LinkHarness, LINK_STATUS, OTHER,
    OUTSTATION, REQUEST_LINK_STATUS,
};
use crate::master::tests::harness::requests::{empty_response, unsol_null};
use crate::master::tests::harness::TestApp;
use crate::master::{AssociationConfig, Classes, EventClasses, ReadRequest};
use crate::util::test_support::{user_data, watchdog, MASTER_USER_DATA};

/// Two outstations on one link
const A: u16 = OUTSTATION;
const B: u16 = OTHER;

const fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

/// What the master sent
#[derive(Clone, Debug, PartialEq)]
enum Sent {
    /// An application request to an outstation: its function code and object headers, without
    /// the control byte
    Request(u16, Vec<u8>),
    /// `REQUEST_LINK_STATUS` to an outstation
    LinkStatus(u16),
}

/// One event class (1-3), or class 0 for 0
fn class(class: u8) -> Classes {
    Classes::new(
        class == 0,
        EventClasses::new(class == 1, class == 2, class == 3),
    )
}

/// A read of `classes`, which is one class, sent to `destination`: a g60 header for all objects
fn read(destination: u16, classes: Classes) -> Sent {
    let variation = match classes {
        x if x == class(0) => 1,
        x if x == class(1) => 2,
        x => panic!("not one of the classes the tests read: {x:?}"),
    };
    Sent::Request(
        destination,
        vec![FunctionCode::Read.as_u8(), 60, variation, 0x06],
    )
}

/// An association with a response timeout of `response_timeout` seconds, nothing to do on
/// startup, and a keep-alive timeout
fn keep_alive(response_timeout: u64, keep_alive: Duration) -> AssociationConfig {
    let timeout = crate::app::Timeout::from_secs(response_timeout).unwrap();
    association_config()
        .response_timeout(timeout)
        .keep_alive(Some(Period::saturating(keep_alive)))
}

// catches a keep-alive period restarted by input the master can't use, or not restarted by a
// link-layer message it receives: these are frames and segments only the real link and transport
// layers tell apart
#[tokio::test(start_paused = true)]
async fn responses_and_link_layer_messages_from_the_outstation_restart_the_keep_alive_period() {
    watchdog(async {
        let mut harness =
            LinkHarness::with_association(keep_alive(1, secs(10)), TestApp::new()).await;
        let start = Instant::now();

        // an unsolicited response, which the master confirms
        tokio::time::advance(secs(7)).await;
        harness.read(&fragment(A, &unsol_null(0, false))).await;
        assert_eq!(next_frame(&mut harness, start).await, (secs(7), confirm(A)));
        assert_eq!(
            next_frame(&mut harness, start).await,
            (secs(17), Sent::LinkStatus(A))
        );
        harness.read(&header_only(A, LINK_STATUS)).await;

        // the response to a user read
        tokio::time::advance(secs(3)).await;
        let association = harness.association.clone();
        let user_read = tokio::spawn(async move {
            association
                .read(ReadRequest::new().add_classes(class(0)))
                .await
        });
        assert_eq!(
            next_frame(&mut harness, start).await,
            (secs(20), read(A, class(0)))
        );
        harness.read(&fragment(A, &empty_response(0))).await;
        assert_eq!(user_read.await.unwrap(), Ok(()));
        assert_eq!(
            next_frame(&mut harness, start).await,
            (secs(30), Sent::LinkStatus(A))
        );
        harness.read(&header_only(A, LINK_STATUS)).await;

        // a link-layer request, which the link layer answers
        tokio::time::advance(secs(4)).await;
        harness.read(&header_only(A, REQUEST_LINK_STATUS)).await;
        let reply = harness.pop_write().await;
        assert_eq!(reply[3..8], [0x8B, 0x00, 0x04, 0x01, 0x00]);
        assert_eq!(
            next_frame(&mut harness, start).await,
            (secs(44), Sent::LinkStatus(A))
        );
        harness.read(&header_only(A, LINK_STATUS)).await;

        // a malformed fragment doesn't count
        tokio::time::advance(secs(5)).await;
        harness.read(&fragment(A, &[0xC0, 0x81, 0x00])).await;
        assert_eq!(
            next_frame(&mut harness, start).await,
            (secs(54), Sent::LinkStatus(A))
        );
        harness.read(&header_only(A, LINK_STATUS)).await;

        // nor does a first segment that doesn't complete a fragment
        tokio::time::advance(secs(5)).await;
        let data = empty_response(0);
        harness.read(&segment(A, true, false, 0, &data)).await;
        assert_eq!(
            next_frame(&mut harness, start).await,
            (secs(64), Sent::LinkStatus(A))
        );
    })
    .await;
}

// catches a driver that doesn't pass a poll's messages from its handle to the core as they are, or
// gives the core a message with the time its wait for messages began rather than when the message
// arrived: the tests above add, demand and remove polls on the core directly
#[tokio::test(start_paused = true)]
async fn polls_are_added_demanded_and_removed_through_their_handles() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let start = Instant::now();

        // added 3 s into the driver's wait for a message, so it first runs at 13 s, not 10 s
        tokio::time::advance(secs(3)).await;
        let request = ReadRequest::new().add_classes(class(1));
        let poll = harness
            .association
            .add_poll(request, secs(10))
            .await
            .unwrap();
        assert_eq!(
            next_frame(&mut harness, start).await,
            (secs(13), read(A, class(1)))
        );
        harness.read(&fragment(A, &empty_response(0))).await;

        tokio::time::advance(secs(3)).await;
        poll.demand().await.unwrap();
        assert_eq!(
            next_frame(&mut harness, start).await,
            (secs(16), read(A, class(1)))
        );
        harness.read(&fragment(A, &empty_response(1))).await;

        poll.remove().await.unwrap();
        harness.expect_silence_for(secs(100)).await;
    })
    .await;
}

// catches a driver that gives the core an association added through the channel with the time its
// wait for messages began, so the association's keep-alive comes due early, or that sends the
// association's link status requests to another outstation:
// `each_association_has_its_own_keep_alive` adds the association on the core directly
#[tokio::test(start_paused = true)]
async fn an_association_added_through_the_channel_times_its_keep_alive_from_when_it_is_added() {
    watchdog(async {
        let mut harness =
            LinkHarness::with_association(keep_alive(1, secs(10)), TestApp::new()).await;
        let start = Instant::now();

        // added 4 s into the driver's wait for A's keep-alive
        tokio::time::advance(secs(4)).await;
        harness
            .master
            .add_association(endpoint(B), keep_alive(1, secs(3)), TestApp::new())
            .await
            .unwrap();
        assert_eq!(
            next_frame(&mut harness, start).await,
            (secs(7), Sent::LinkStatus(B))
        );
    })
    .await;
}

/// What the master wrote next over `harness`'s connection, and when since `start`
async fn next_frame(harness: &mut LinkHarness, start: Instant) -> (Duration, Sent) {
    // REQUEST_LINK_STATUS sent by the master (DIR = 1, PRM = 1)
    const MASTER_REQUEST_LINK_STATUS: u8 = 0xC9;

    let frame = harness.pop_write().await;
    let destination = u16::from_le_bytes([frame[4], frame[5]]);
    let sent = match frame[3] {
        MASTER_REQUEST_LINK_STATUS => Sent::LinkStatus(destination),
        MASTER_USER_DATA => {
            let (_, data) = user_data(&frame).expect("a frame without data");
            Sent::Request(destination, data[1..].to_vec())
        }
        control => panic!("unexpected link control: {control:#04X}"),
    };
    (start.elapsed(), sent)
}

/// A confirm sent to `destination`
fn confirm(destination: u16) -> Sent {
    Sent::Request(destination, vec![FunctionCode::Confirm.as_u8()])
}
