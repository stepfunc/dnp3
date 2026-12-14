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
//!   association doesn't hold up the others. An association added again at the address of one
//!   that was removed has one place in line, like any other.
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
//! The tests run on the synchronous core harness, except three over dnp3's Tokio I/O loop and the
//! real link and transport layers: the keep-alive period's restart, which depends on frames and
//! segments only those layers tell apart, and polls and an association managed through their
//! handles, whose messages the I/O loop gives the core with the time each arrived.

use crate::master::tests::harness::OTHER;
use crate::master::tests::outcomes::OUTSTATION;
use crate::util::test_support::named_case;
use core::time::Duration;

use crate::app::{Iin, Iin1, Iin2, Period, Sequence, Variation};
use crate::link::EndpointAddress;
use crate::master::association::AssociationConfig;
use crate::master::poll::PollId;
use crate::master::session::core_harness::{
    create_association_as_configured, MasterHarness, TestMaster,
};
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::{
    class, class_scan_request, empty_response_custom_iin,
};
use crate::master::tests::harness::{TestApp, TestTime};
use crate::master::{Classes, ReadRequest, TaskError};
use crate::util::test_support::Sent as Transmitted;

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

/// A read of `classes` sent to `destination`
fn read(destination: EndpointAddress, classes: Classes) -> Sent {
    let request = class_scan_request(classes, Sequence::new(0));
    Sent::Request(destination, request[1..].to_vec())
}

/// An association config with a response timeout and nothing to do on startup
fn quiet(response_timeout: u64) -> AssociationConfig {
    AssociationConfig {
        response_timeout: Period::from_secs(response_timeout),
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
struct Harness<'a> {
    master: MasterHarness<'a>,
    /// The destination and sequence of the last request the master sent
    last: Option<(EndpointAddress, Sequence)>,
}

/// A master with an association with [`A`] with `config`, added when the clock starts, for a
/// [`Harness`]
fn owner(config: AssociationConfig) -> TestMaster {
    create_association_as_configured(config, TestTime::Clock)
}

impl<'a> Harness<'a> {
    /// A session of `owner`, from [`owner`]
    fn new(owner: &'a mut TestMaster) -> Self {
        Self {
            master: owner.begin(),
            last: None,
        }
    }

    /// Move the clock to `at`, then expect the next thing the master sent to be `expected`, sent
    /// then. A transmission the master made earlier is still there with its own time, so one sent
    /// early fails as one sent late does
    fn expect_at(&mut self, at: Duration, expected: Sent) {
        let wait = at.saturating_sub(self.master.elapsed());
        self.master.advance(wait);
        assert_eq!(self.next_sent(), Some((at, expected)));
    }

    /// The next thing the master sent, and when, if it sent anything the test hasn't looked at
    fn next_sent(&mut self) -> Option<(Duration, Sent)> {
        self.master.next_transmission().map(|next| {
            let sent = match next.sent {
                Transmitted::LinkStatusRequest => Sent::LinkStatus(next.to),
                Transmitted::Fragment(data) => {
                    self.last = Some((next.to, Sequence::new(data[0])));
                    Sent::Request(next.to, data[1..].to_vec())
                }
            };
            (next.at, sent)
        })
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
    let mut owner = owner(quiet(1));
    let mut harness = Harness::new(&mut owner);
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

// catches a removal that leaves the removed association its place in line: added again at its
// address, the association would have two places, and take two turns in a row while another
// association waits. Either may go first
#[test]
fn an_association_added_again_at_its_address_takes_one_turn_at_a_time() {
    let mut owner = owner(quiet(1));
    let mut harness = Harness::new(&mut owner);
    harness
        .master
        .add_association(B, quiet(1), TestApp::new())
        .unwrap();
    let _removed = harness.read(B, class(0));
    harness.expect_at(secs(0), read(B, class(0)));
    harness
        .master
        .replace_association(B, quiet(1), TestApp::new());
    let reads: Vec<_> = [(A, 1), (A, 2), (B, 1), (B, 2)]
        .into_iter()
        .map(|(association, n)| harness.read(association, class(n)))
        .collect();
    // the answer to the removed association's read, which ends its response window
    harness.respond();

    let mut sent = Vec::new();
    for _ in 0..4 {
        sent.push(harness.next_sent());
        harness.respond();
    }
    let (first, second) = match sent.first() {
        Some(Some((_, Sent::Request(B, _)))) => (B, A),
        _ => (A, B),
    };
    assert_eq!(
        sent,
        [
            Some((secs(0), read(first, class(1)))),
            Some((secs(0), read(second, class(1)))),
            Some((secs(0), read(first, class(2)))),
            Some((secs(0), read(second, class(2)))),
        ]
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
    let mut owner = owner(integrity);
    let mut harness = Harness::new(&mut owner);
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
    let mut owner = owner(quiet(1));
    let mut harness = Harness::new(&mut owner);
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
    let mut owner = owner(quiet(5));
    let mut harness = Harness::new(&mut owner);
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
    let mut owner = owner(quiet(1));
    let mut harness = Harness::new(&mut owner);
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
    let mut owner = owner(quiet(1));
    let mut harness = Harness::new(&mut owner);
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
    let mut owner = owner(quiet(1));
    let mut harness = Harness::new(&mut owner);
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
            let mut owner = owner(quiet(5));
            let mut harness = Harness::new(&mut owner);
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
    let mut owner = owner(quiet(1));
    let mut harness = Harness::new(&mut owner);
    let poll = harness.add_poll(A, class(1), secs(10));

    expect_answered(&mut harness, &[(secs(10), read(A, class(1)))]);
    harness.master.advance(secs(2));
    harness.master.remove_poll(poll);
    harness.master.expect_silence_for(secs(100));
}

// catches a master that runs the poll added first rather than the one due first, or polls due
// together out of the order they were added
#[test]
fn the_poll_that_comes_due_first_runs_first_and_polls_due_together_run_in_the_order_added() {
    let mut owner = owner(quiet(1));
    let mut harness = Harness::new(&mut owner);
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
    let mut owner = owner(quiet(10));
    let mut harness = Harness::new(&mut owner);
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
    let mut owner = owner(keep_alive(1, secs(10)));
    let mut harness = Harness::new(&mut owner);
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
    let mut owner = owner(keep_alive(1, secs(10)));
    let mut harness = Harness::new(&mut owner);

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
    let mut owner = owner(config);
    let mut harness = Harness::new(&mut owner);

    harness.expect_at(secs(60), Sent::LinkStatus(A));
}

// catches an unanswered keep-alive that's never repeated, or repeated before the response timeout
#[test]
fn an_unanswered_keep_alive_is_repeated_after_each_response_timeout() {
    let mut owner = owner(keep_alive(1, secs(10)));
    let mut harness = Harness::new(&mut owner);

    harness.expect_at(secs(10), Sent::LinkStatus(A));
    harness.expect_at(secs(11), Sent::LinkStatus(A));
    expect_answered(&mut harness, &[(secs(12), Sent::LinkStatus(A))]);
    harness.expect_at(secs(22), Sent::LinkStatus(A));
}

// catches associations that share one keep-alive timer
#[test]
fn each_association_has_its_own_keep_alive() {
    let mut owner = owner(keep_alive(1, secs(10)));
    let mut harness = Harness::new(&mut owner);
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
