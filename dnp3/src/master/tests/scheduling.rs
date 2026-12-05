// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! How the master schedules the requests, automatic tasks, polls and keep-alives of its
//! associations
//!
//! The rules these tests establish:
//! - User requests (reads, commands and other API calls) of every association go before the
//!   automatic tasks, polls and keep-alives of any association. Each association runs its own user
//!   requests in the order they were queued.
//! - Associations take turns. The association that just started a task goes to the back of the
//!   line, both among user requests and among automatic tasks, polls and keep-alives, so one busy
//!   association doesn't hold up the others.
//! - Within an association, automatic tasks (such as the startup integrity scan) go before polls,
//!   and a due poll goes before a due keep-alive.
//! - A poll first runs one period after it's added, and then one period after each run
//!   completes, so a slow response delays the next run by as much. A failed run, whether it timed
//!   out or was rejected, is rescheduled the same way and isn't retried sooner, unless the poll was
//!   demanded while it ran. A period under 1 ms counts as 1 ms, so a poll that fails before
//!   anything is written doesn't hold up anything else, even with no period.
//! - Demanding a poll runs it at once, and its next run is one period after that run completes.
//!   Demanding a poll while it runs makes it run again as soon as that run completes or fails. A
//!   removed poll never runs again.
//! - Within an association, when the master picks a poll it takes the first one added that is
//!   already due, whichever came due first. If no poll is due, it waits for the earliest deadline.
//! - With a keep-alive timeout, the master sends `REQUEST_LINK_STATUS` once nothing has been
//!   received from the outstation for that long, and not before.
//! - The period restarts whenever the master receives a parsed response (solicited or
//!   unsolicited) or a link-layer message (a `LINK_STATUS` reply or a link-layer request) from the
//!   outstation. A malformed fragment, or a transport segment that doesn't complete a fragment,
//!   doesn't restart it.
//! - An unanswered keep-alive is sent again after each response timeout, until it's answered.
//! - Between tasks the master waits until the next one is due. It doesn't keep asking to be
//!   polled, which the harness's poll budget would fail.
//!
//! The tests run on the synchronous core harness, except three over the Tokio driver and the real
//! link and transport layers: the keep-alive period's restart, which depends on frames and
//! segments only those layers tell apart, and polls and an association managed through their
//! handles, whose messages the driver gives the core with the time each arrived.

use std::time::Duration;

use tokio::time::Instant;

use crate::app::{FunctionCode, Iin, Iin1, Iin2, Period, Sequence, Timeout, Variation};
use crate::link::EndpointAddress;
use crate::master::association::AssociationConfig;
use crate::master::poll::PollId;
use crate::master::session::core_harness::{
    create_association_as_configured, MasterHarness, Sent as Transmitted,
};
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::link::{
    app_data, fragment, header_only, segment, LinkHarness, LINK_STATUS, OTHER, OUTSTATION,
    REQUEST_LINK_STATUS,
};
use crate::master::tests::harness::requests::{
    class_scan_request, empty_response, empty_response_custom_iin, unsol_null,
};
use crate::master::tests::harness::{TestApp, TestTime};
use crate::master::{Classes, EventClasses, ReadRequest, TaskError};
use crate::util::test_support::{named_case, watchdog};

/// Two outstations on one link
const A: EndpointAddress = OUTSTATION;
const B: EndpointAddress = OTHER;

const fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

const fn millis(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

/// What the master sent
#[derive(Clone, Debug, PartialEq)]
enum Sent {
    /// An application request to an outstation: its function code and object headers, without
    /// the control byte
    Request(EndpointAddress, Vec<u8>),
    /// `REQUEST_LINK_STATUS` to an outstation
    LinkStatus(EndpointAddress),
}

/// One event class (1-3), or class 0 for 0
fn class(class: u8) -> Classes {
    Classes::new(
        class == 0,
        EventClasses::new(class == 1, class == 2, class == 3),
    )
}

/// A read of `classes` sent to `destination`
fn read(destination: EndpointAddress, classes: Classes) -> Sent {
    let request = class_scan_request(classes, Sequence::new(0));
    Sent::Request(destination, request[1..].to_vec())
}

/// A confirm sent to `destination`
fn confirm(destination: EndpointAddress) -> Sent {
    Sent::Request(destination, vec![FunctionCode::Confirm.as_u8()])
}

/// An association config with a response timeout and nothing to do on startup
fn quiet(response_timeout: u64) -> AssociationConfig {
    AssociationConfig {
        response_timeout: Timeout::from_secs(response_timeout).unwrap(),
        ..AssociationConfig::quiet()
    }
}

/// [`quiet`] with a keep-alive timeout
fn keep_alive(response_timeout: u64, keep_alive: Duration) -> AssociationConfig {
    AssociationConfig {
        keep_alive: Some(Period::saturating(keep_alive)),
        ..quiet(response_timeout)
    }
}

/// A master whose associations' requests the test answers
struct Harness {
    master: MasterHarness,
    /// The destination and sequence of the last request the master sent
    last: Option<(EndpointAddress, Sequence)>,
}

impl Harness {
    /// A master with an association with [`A`] with `config`, added when the clock starts
    fn new(config: AssociationConfig) -> Self {
        Self {
            master: create_association_as_configured(config, TestTime::Clock),
            last: None,
        }
    }

    /// Move the clock to `at`, then expect the next thing the master sent to be `expected`, sent
    /// then. A transmission the master made earlier is still there with its own time, so one sent
    /// early fails as one sent late does
    fn expect_at(&mut self, at: Duration, expected: Sent) {
        let wait = at.saturating_sub(self.master.elapsed());
        self.master.advance(wait);
        let next = self.master.next_transmission().map(|next| {
            let sent = match next.sent {
                Transmitted::LinkStatusRequest => Sent::LinkStatus(next.to),
                Transmitted::Fragment(data) => {
                    self.last = Some((next.to, Sequence::new(data[0])));
                    Sent::Request(next.to, data[1..].to_vec())
                }
            };
            (next.at, sent)
        });
        assert_eq!(next, Some((at, expected)));
    }

    /// Answer the last request with an empty response
    fn respond(&mut self) {
        self.respond_with_iin(Iin::default());
    }

    /// Answer the last request with an empty response carrying `iin`
    fn respond_with_iin(&mut self, iin: Iin) {
        let (source, seq) = self.last.take().expect("no request to answer");
        self.master
            .process_response_from(source, &empty_response_custom_iin(seq, iin));
    }

    /// Read `classes` from the outstation at `address`
    fn read(&mut self, address: EndpointAddress, classes: Classes) -> Slot<Result<(), TaskError>> {
        self.master
            .association(address)
            .read(ReadRequest::new().add_classes(classes))
    }

    fn add_poll(&mut self, address: EndpointAddress, classes: Classes, period: Duration) -> PollId {
        self.master
            .association(address)
            .add_poll(ReadRequest::new().add_classes(classes), period)
    }
}

/// Expect the next transmissions, each when it's sent, answering each at once
fn expect_answered(harness: &mut Harness, expected: &[(Duration, Sent)]) {
    for (at, sent) in expected {
        harness.expect_at(*at, sent.clone());
        match sent {
            Sent::Request(..) => harness.respond(),
            Sent::LinkStatus(source) => harness.master.process_link_status_from(*source),
        }
    }
}

// --- associations take turns ---

// catches an association whose queued requests all run before another's, or out of order
#[test]
fn queued_user_requests_alternate_between_associations() {
    let mut harness = Harness::new(quiet(1));
    harness
        .master
        .add_association(B, quiet(1), TestApp::new())
        .unwrap();

    // the master is busy with a read of A, while three more reads of A and two of B queue up
    let mut reads = vec![harness.read(A, class(0))];
    harness.expect_at(secs(0), read(A, class(0)));
    for (association, n) in [(A, 1), (A, 2), (A, 3), (B, 1), (B, 2)] {
        reads.push(harness.read(association, class(n)));
    }
    harness.respond();

    expect_answered(
        &mut harness,
        &[
            (secs(0), read(B, class(1))),
            (secs(0), read(A, class(1))),
            (secs(0), read(B, class(2))),
            (secs(0), read(A, class(2))),
            (secs(0), read(A, class(3))),
        ],
    );
    for read in reads {
        assert_eq!(read.take(), Some(Ok(())));
    }
}

// catches a due automatic task or poll of any association that runs before a queued user request,
// or a startup integrity scan that runs after its association's polls
#[test]
fn user_requests_of_every_association_go_before_auto_tasks_and_polls() {
    let integrity = AssociationConfig {
        startup_integrity_classes: class(0),
        ..quiet(60)
    };
    let mut harness = Harness::new(integrity);
    harness.expect_at(secs(0), read(A, class(0)));

    // while A's startup integrity scan waits for its response: B is added, which has its own
    // startup integrity scan to do, each association gets a poll and a queued read, and the polls
    // fall due
    harness
        .master
        .add_association(B, integrity, TestApp::new())
        .unwrap();
    harness.add_poll(A, class(1), secs(5));
    harness.add_poll(B, class(2), secs(5));
    let reads = [harness.read(A, class(3)), harness.read(B, class(3))];
    harness.master.advance(secs(5));
    harness.respond();

    expect_answered(
        &mut harness,
        &[
            // the user requests, A first because B was added behind it
            (secs(5), read(A, class(3))),
            (secs(5), read(B, class(3))),
            // then A's poll and B's startup integrity scan, which goes before B's poll
            (secs(5), read(A, class(1))),
            (secs(5), read(B, class(0))),
            (secs(5), read(B, class(2))),
            // the next round of polls
            (secs(10), read(A, class(1))),
            (secs(10), read(B, class(2))),
        ],
    );
    for read in reads {
        assert_eq!(read.take(), Some(Ok(())));
    }
}

// catches an association whose due polls all run before another's
#[test]
fn due_polls_alternate_between_associations_every_round() {
    let mut harness = Harness::new(quiet(1));
    harness
        .master
        .add_association(B, quiet(1), TestApp::new())
        .unwrap();
    harness.add_poll(A, class(1), secs(10));
    harness.add_poll(A, class(2), secs(10));
    harness.add_poll(B, class(1), secs(10));
    harness.add_poll(B, class(2), secs(10));

    for round in [secs(10), secs(20), secs(30)] {
        expect_answered(
            &mut harness,
            &[
                (round, read(A, class(1))),
                (round, read(B, class(1))),
                (round, read(A, class(2))),
                (round, read(B, class(2))),
            ],
        );
    }
}

// --- polls ---

// catches a poll whose next run is timed from when the last one started, or that runs at once
#[test]
fn a_poll_runs_one_period_after_it_is_added_and_one_period_after_each_run_completes() {
    let mut harness = Harness::new(quiet(5));
    harness.add_poll(A, class(1), secs(10));

    expect_answered(&mut harness, &[(secs(10), read(A, class(1)))]);

    // the outstation takes 3 seconds to answer, which pushes the next run back as much
    harness.expect_at(secs(20), read(A, class(1)));
    harness.master.advance(secs(3));
    harness.respond();

    expect_answered(&mut harness, &[(secs(33), read(A, class(1)))]);
    harness.expect_at(secs(43), read(A, class(1)));
}

// catches a failed poll retried before its period, whether it timed out or was rejected
#[test]
fn a_failed_poll_runs_again_one_period_after_it_fails() {
    let mut harness = Harness::new(quiet(1));
    harness.add_poll(A, class(1), secs(10));

    // no response: the poll fails when the response times out
    harness.expect_at(secs(10), read(A, class(1)));

    // a response with IIN2.1 (object unknown) and no data: the poll fails at once
    harness.expect_at(secs(21), read(A, class(1)));
    harness.respond_with_iin(Iin::new(Iin1::default(), Iin2::new(0x02)));

    harness.expect_at(secs(31), read(A, class(1)));
}

// catches a poll with no period that fails before anything is written and is then due again at
// once, so the master never gets to the user's read
#[test]
fn a_poll_with_no_period_that_cannot_be_sent_does_not_hold_up_other_requests() {
    let mut harness = Harness::new(quiet(1));
    // more object headers than fit in the transmit buffer: its run fails before anything is
    // written
    let too_large = (0..100).fold(ReadRequest::new(), |request, _| {
        request.add_one_byte_range(Variation::Group1Var2, 0, 1)
    });
    harness.master.add_poll(too_large, Duration::ZERO);
    // the poll runs and fails once its period is up
    harness.master.advance(millis(1));

    let user_read = harness.read(A, class(1));
    harness.expect_at(millis(1), read(A, class(1)));
    harness.respond();
    assert_eq!(user_read.take(), Some(Ok(())));
}

// catches a demand that waits for the period, or leaves the period running from before the demand
#[test]
fn demanding_a_poll_runs_it_at_once_and_restarts_its_period() {
    let mut harness = Harness::new(quiet(1));
    let poll = harness.add_poll(A, class(1), secs(10));

    harness.master.advance(secs(3));
    harness.master.demand_poll(poll);
    expect_answered(
        &mut harness,
        &[(secs(3), read(A, class(1))), (secs(13), read(A, class(1)))],
    );
}

// catches a demand made while the poll runs that's dropped, or that waits for the period, whether
// the run completes or times out
#[test]
fn demanding_a_poll_while_it_runs_runs_it_again_when_that_run_ends() {
    // the response comes 2 seconds after the poll is demanded, or never and the run times out
    let cases = [
        ("completes", true, secs(12)),
        ("times out", false, secs(15)),
    ];
    for (name, answered, ended) in cases {
        named_case(name, || {
            let mut harness = Harness::new(quiet(5));
            let poll = harness.add_poll(A, class(1), secs(10));

            harness.expect_at(secs(10), read(A, class(1)));
            harness.master.demand_poll(poll);
            if answered {
                harness.master.advance(secs(2));
                harness.respond();
            }

            expect_answered(
                &mut harness,
                &[
                    (ended, read(A, class(1))),
                    (ended.saturating_add(secs(10)), read(A, class(1))),
                ],
            );
        });
    }
}

// catches a removed poll that still runs
#[test]
fn a_removed_poll_never_runs_again() {
    let mut harness = Harness::new(quiet(1));
    let poll = harness.add_poll(A, class(1), secs(10));

    expect_answered(&mut harness, &[(secs(10), read(A, class(1)))]);
    harness.master.advance(secs(2));
    harness.master.remove_poll(poll);
    harness.master.expect_idle_for(secs(100));
}

// catches a master that runs the poll added first rather than the one due first, or polls due
// together out of the order they were added
#[test]
fn the_poll_that_comes_due_first_runs_first_and_polls_due_together_run_in_the_order_added() {
    let mut harness = Harness::new(quiet(1));
    harness.add_poll(A, class(1), secs(10));
    harness.add_poll(A, class(2), secs(4));

    expect_answered(
        &mut harness,
        &[
            (secs(4), read(A, class(2))),
            (secs(8), read(A, class(2))),
            (secs(10), read(A, class(1))),
            (secs(12), read(A, class(2))),
            (secs(16), read(A, class(2))),
            // both are due
            (secs(20), read(A, class(1))),
            (secs(20), read(A, class(2))),
        ],
    );
}

// catches polls that came due while the master was busy running in the order they came due
// rather than the order they were added
#[test]
fn polls_already_due_when_the_master_becomes_free_run_in_the_order_added() {
    let mut harness = Harness::new(quiet(10));
    harness.add_poll(A, class(1), secs(10));
    harness.add_poll(A, class(2), secs(4));

    // a user read keeps the master busy from 3 s to 12 s, while both polls come due: the second at
    // 4 s, the first at 10 s
    harness.master.advance(secs(3));
    let user_read = harness.read(A, class(0));
    harness.expect_at(secs(3), read(A, class(0)));
    harness.master.advance(secs(9));
    harness.respond();
    assert_eq!(user_read.take(), Some(Ok(())));

    expect_answered(
        &mut harness,
        &[
            (secs(12), read(A, class(1))),
            (secs(12), read(A, class(2))),
            (secs(16), read(A, class(2))),
            (secs(20), read(A, class(2))),
            (secs(22), read(A, class(1))),
        ],
    );
}

// catches a keep-alive that goes before a due poll, or that's sent though the polls' responses
// keep coming
#[test]
fn a_due_poll_goes_before_a_due_keep_alive() {
    let mut harness = Harness::new(keep_alive(1, secs(10)));
    harness.add_poll(A, class(1), secs(10));

    // both are due, and the poll goes first. It isn't answered, so the keep-alive follows as soon
    // as the poll times out
    harness.expect_at(secs(10), read(A, class(1)));
    harness.expect_at(secs(11), Sent::LinkStatus(A));
    harness.master.process_link_status_from(A);

    // both are due again. While the outstation answers the polls, the keep-alive is never needed
    expect_answered(
        &mut harness,
        &[(secs(21), read(A, class(1))), (secs(31), read(A, class(1)))],
    );
    harness.expect_at(secs(41), read(A, class(1)));
}

// --- keep-alive ---

// catches a keep-alive sent before the link is silent for the timeout, or timed from the request
// rather than the reply
#[test]
fn keep_alive_requests_link_status_after_the_link_is_silent_for_the_timeout() {
    let mut harness = Harness::new(keep_alive(1, secs(10)));

    expect_answered(&mut harness, &[(secs(10), Sent::LinkStatus(A))]);

    // the reply comes 500 ms late, and the period restarts from the reply
    harness.expect_at(secs(20), Sent::LinkStatus(A));
    harness.master.advance(millis(500));
    harness.master.process_link_status_from(A);

    harness.expect_at(millis(30_500), Sent::LinkStatus(A));
}

// catches a default keep-alive other than 60 seconds
#[test]
fn the_default_keep_alive_requests_link_status_after_60_seconds() {
    let config = AssociationConfig {
        keep_alive: AssociationConfig::default().keep_alive,
        ..quiet(1)
    };
    let mut harness = Harness::new(config);

    harness.expect_at(secs(60), Sent::LinkStatus(A));
}

/// What the master wrote next over `harness`'s connection, and when since `start`
async fn next_frame(harness: &mut LinkHarness, start: Instant) -> (Duration, Sent) {
    // link control bytes sent by the master (DIR = 1, PRM = 1)
    const MASTER_USER_DATA: u8 = 0xC4;
    const MASTER_REQUEST_LINK_STATUS: u8 = 0xC9;

    let frame = harness.pop_write().await;
    let destination = EndpointAddress::raw(u16::from_le_bytes([frame[4], frame[5]]));
    let sent = match frame[3] {
        MASTER_REQUEST_LINK_STATUS => Sent::LinkStatus(destination),
        MASTER_USER_DATA => Sent::Request(destination, app_data(&frame)[1..].to_vec()),
        control => panic!("unexpected link control: {control:#04X}"),
    };
    (start.elapsed(), sent)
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
        harness
            .read(&fragment(A, &unsol_null(Sequence::new(0), false)))
            .await;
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
        harness
            .read(&fragment(A, &empty_response(Sequence::new(0))))
            .await;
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
        let data = empty_response(Sequence::new(0));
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
        harness
            .read(&fragment(A, &empty_response(Sequence::new(0))))
            .await;

        tokio::time::advance(secs(3)).await;
        poll.demand().await.unwrap();
        assert_eq!(
            next_frame(&mut harness, start).await,
            (secs(16), read(A, class(1)))
        );
        harness
            .read(&fragment(A, &empty_response(Sequence::new(1))))
            .await;

        poll.remove().await.unwrap();
        harness.expect_idle_for(secs(100)).await;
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
            .add_association(B, keep_alive(1, secs(3)), TestApp::new())
            .await
            .unwrap();
        assert_eq!(
            next_frame(&mut harness, start).await,
            (secs(7), Sent::LinkStatus(B))
        );
    })
    .await;
}

// catches an unanswered keep-alive that's never repeated, or repeated before the response timeout
#[test]
fn an_unanswered_keep_alive_is_repeated_after_each_response_timeout() {
    let mut harness = Harness::new(keep_alive(1, secs(10)));

    harness.expect_at(secs(10), Sent::LinkStatus(A));
    harness.expect_at(secs(11), Sent::LinkStatus(A));
    expect_answered(&mut harness, &[(secs(12), Sent::LinkStatus(A))]);
    harness.expect_at(secs(22), Sent::LinkStatus(A));
}

// catches associations that share one keep-alive timer
#[test]
fn each_association_has_its_own_keep_alive() {
    let mut harness = Harness::new(keep_alive(1, secs(10)));
    harness.master.advance(secs(4));
    harness
        .master
        .add_association(B, keep_alive(1, secs(3)), TestApp::new())
        .unwrap();

    expect_answered(
        &mut harness,
        &[
            (secs(7), Sent::LinkStatus(B)),
            (secs(10), Sent::LinkStatus(A)),
            (secs(10), Sent::LinkStatus(B)),
            (secs(13), Sent::LinkStatus(B)),
        ],
    );
}
