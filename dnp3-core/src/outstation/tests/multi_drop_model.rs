// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A channel of several outstations against one model of each and a model of the channel
//!
//! Each outstation has its own instance of the session model of `session_model.rs`, with its own
//! setup, which predicts every response it sends, with its send time, and every callback it makes,
//! from its own events, confirm waits, enabled classes, sequence numbers and broadcast state. The
//! channel gives each model only what its outstation should see: a request, confirm or update goes
//! to the model of the outstation it's addressed to, a broadcast, a clock advance and a new
//! connection go to every model, and each model gets only the responses that came from its
//! outstation's address. On top of the models, the channel checks what they can't see:
//! - after every step, the outstations the step wasn't addressed to sent nothing and made no
//!   callback, so a request, a confirm, an update and its events belong to the addressed outstation
//!   only, and a confirm addressed to one never ends another's wait, even with the sequence number
//!   that one awaits;
//! - a broadcast reaches every outstation, each answering it by its own setup: the ones that don't
//!   process broadcasts report it ignored and change nothing else;
//! - what the outstations send at one instant goes in the order they were added: the channel runs
//!   each one's timers in that order, and offers one transmission at a time (the harness checks
//!   that frames of different transmissions don't interleave and that their transport sequence
//!   runs on across outstations);
//! - the channel waits until the earliest of the outstations' own deadlines, each predicted by its
//!   model: the confirm timeout, the timeout of a solicited confirm awaited in the unsolicited
//!   confirm wait, the end of the retry delay, and, for the first outstation added while it awaits
//!   no confirm, the channel's keep-alive;
//! - with a keep-alive, the first outstation added sends a link status request when the keep-alive
//!   falls due while it awaits no confirm, or when the confirm wait it's in then times out. Every
//!   fragment from the master, to any outstation or broadcast, and every link status request sent
//!   restart it.
//!
//! The clock advances in steps to each deadline the channel model predicts, so every timeout is
//! checked at its instant, against every model.
//!
//! The setup has two to four outstations, added in a shuffled order, so the order added differs
//! from the order of their addresses, each with its own setup from the session model's generator:
//! unsolicited support, retries, limits of each class and fragment sizes. Half the cases share one
//! confirm timeout across the outstations and half share one retry delay, so their deadlines often
//! coincide; the others draw their own. Broadcast processing is on for about half the outstations.
//! Half the cases have a keep-alive. The inputs are the session model's updates, requests, repeats
//! and confirms, each to one outstation; confirms of the sequence number and kind one outstation
//! awaits sent to another; broadcasts; clock advances to, just before and just past the channel's
//! next deadline; and new connections. Every outstation's sequence numbers start at 0, so they
//! overlap, and so do its events' ids. Runs of inputs start an outstation's unsolicited responses,
//! have two outstations answer READs at the same instant and wait for their timeouts, and send a
//! READ in an unsolicited confirm wait, where it's deferred, then its confirm to another
//! outstation and to its own. Two of the addresses differ only in their high byte. In one case in
//! eight, the first two outstations start with a fixed history that reaches a solicited confirm's
//! deadline earlier than the unsolicited confirm wait's it's nested in, after an unsolicited
//! retry, and starts a new session while a READ's confirm is awaited. A random advance while the
//! next deadline is 1 ms away goes at most 32 ms, so a short repeating timer isn't visited
//! thousands of times. A case ends by draining each outstation in turn.
//!
//! Not modelled: the unsolicited hold, whose early sends the session model accepts only within a
//! window, so it can't predict the deadline exactly (`unsolicited_hold.rs` and the session model
//! cover it for one outstation); and, with a keep-alive, unsolicited responses from the first
//! outstation added, whose keep-alive goes before its unsolicited responses but after a deferred
//! READ's answer (`multi_drop.rs` pins a keep-alive due during its unsolicited confirm wait). Link
//! status requests from the master, the self address, other masters and dropped input futures are
//! left to the examples in `multi_drop.rs`.
//!
//! Not observed: each outstation's callbacks are checked on their own, so their order across
//! outstations, such as the order a broadcast reaches them in, is left to
//! `a_dropped_broadcast_goes_no_further` in `multi_drop.rs`. Every step runs the channel until it
//! waits, so input never competes with other work: input handed over before a staged
//! transmission's next frame is left to
//! `a_response_goes_out_whole_before_the_next_request_is_taken` in `multi_drop.rs`, and timers run
//! before input read in time to
//! `a_confirm_read_before_its_timeout_is_accepted_by_a_poll_that_comes_after_it` in
//! `session/receive_tests.rs`. The callback for a request or CONFIRM in idle isn't recorded in a
//! channel of several, so it's left to
//! `requests_and_confirms_in_idle_are_reported_to_the_information_callback` in
//! `request_intake.rs`.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "the model adds small sequence numbers, indices and millisecond times"
)]

use core::time::Duration;

use proptest::prelude::*;

use super::session_model::{
    add_points, advance_choice, broadcast_mode, class_1_events, class_1_read, config,
    confirm_choice, database, function, probe, read_every_class, read_function, setup,
    solicited_only, unsolicited_with_retries, update_each, update_op, AdvanceChoice, ConfirmChoice,
    Function, Input, Model, Op, Request, Setup,
};
use crate::app::Period;
use crate::link::header::BroadcastConfirmMode;
use crate::link::{EndpointAddress, LinkErrorMode};
use crate::outstation::config::{ChannelConfig, OutstationTransport};
use crate::outstation::database::UpdateInfo;
use crate::outstation::tests::harness::*;
use crate::util::test_support::Sent;

/// the master every outstation answers: the default
const MASTER: u16 = 1;

/// the addresses of up to four outstations, the first two the same in their low byte
const ADDRESSES: [u16; 4] = [10, 266, 30, 40];

/// the longest random advance while the next deadline is 1 ms away, which a short timer that
/// repeats, such as a null unsolicited response's, would otherwise visit thousands of times
const SHORT_TIMER_ADVANCE_MS: u64 = 32;

/// the outstations of a case, in the order they were added, and the channel's keep-alive
#[derive(Clone, Debug)]
struct Case {
    stations: Vec<(u16, Setup)>,
    keep_alive_ms: Option<u64>,
}

/// An input to the channel
#[derive(Clone, Debug)]
enum ChannelOp {
    /// an op of the session model for the outstation at this position in the order added, modulo
    /// the number of outstations
    To(usize, Op),
    /// the confirm of the kind given by `uns` that the outstation at `awaited_by` awaits, or would
    /// next, sent to the one at `sent_to`, or the one after it if that's the same
    ConfirmFor {
        awaited_by: usize,
        sent_to: usize,
        uns: bool,
    },
    Broadcast(BroadcastConfirmMode, Function),
    /// relative to the channel's next deadline
    Advance(AdvanceChoice),
    Reconnect,
}

/// A step of the channel, which the models predict
#[derive(Clone, Debug)]
enum Step {
    /// the first session starts
    Start,
    /// an input to the outstation at this position
    To(usize, Input),
    Broadcast(BroadcastConfirmMode, Request),
    /// the clock moves this many ms, to at most the channel's next deadline
    Advance(u64),
    /// the connection drops and a new one starts
    Reconnect,
}

impl Step {
    /// What the model of the outstation at `position` gets, if anything
    fn input_of(&self, position: usize) -> Option<Input> {
        match self {
            Step::Start => Some(Input::Start),
            Step::To(to, input) => (*to == position).then(|| input.clone()),
            Step::Broadcast(mode, request) => Some(Input::Broadcast(*mode, request.clone())),
            Step::Advance(ms) => Some(Input::Advance(*ms)),
            Step::Reconnect => Some(Input::Reconnect),
        }
    }

    /// Whether it carries a fragment from the master, which restarts the keep-alive
    fn is_from_master(&self) -> bool {
        match self {
            Step::To(_, Input::Request(_) | Input::Confirm { .. }) | Step::Broadcast(..) => true,
            Step::To(..) | Step::Start | Step::Advance(_) | Step::Reconnect => false,
        }
    }
}

/// The channel's keep-alive: its period and when it's next due, in ms
#[derive(Copy, Clone, Debug)]
struct KeepAlive {
    period: u64,
    next: u64,
}

/// An outstation of the channel and its model
struct Station {
    address: u16,
    model: Model,
}

/// The model of the channel: the outstations in the order added, the keep-alive and the clock
struct Channel {
    stations: Vec<Station>,
    /// how far an advance relative to the next deadline goes when there's none
    confirm_ms: u64,
    keep_alive: Option<KeepAlive>,
    now: u64,
    next_broadcast_seq: u8,
}

impl Channel {
    fn new(case: &Case) -> Self {
        Self {
            stations: case
                .stations
                .iter()
                .map(|(address, setup)| Station {
                    address: *address,
                    model: Model::new(*setup),
                })
                .collect(),
            confirm_ms: case
                .stations
                .iter()
                .map(|(_, setup)| setup.confirm_ms)
                .max()
                .unwrap(),
            keep_alive: case.keep_alive_ms.map(|period| KeepAlive {
                period,
                next: period,
            }),
            now: 0,
            next_broadcast_seq: 0,
        }
    }

    fn count(&self) -> usize {
        self.stations.len()
    }

    /// The position of the outstation at the link address `address`
    fn position(&self, address: EndpointAddress) -> usize {
        self.stations
            .iter()
            .position(|x| EndpointAddress::raw(x.address) == address)
            .unwrap_or_else(|| panic!("a transmission came from {address}"))
    }

    /// The deadline of the outstation at `position`, as its model predicts it, with the keep-alive
    /// for the first one added while it awaits no confirm
    fn deadline_of(&self, position: usize) -> Option<u64> {
        let model = &self.stations[position].model;
        let keep_alive = self
            .keep_alive
            .filter(|_| position == 0 && model.is_idle())
            .map(|keep_alive| keep_alive.next);
        match (model.timer_deadline(), keep_alive) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// The earliest of the outstations' deadlines
    fn deadline(&self) -> Option<u64> {
        (0..self.count()).filter_map(|x| self.deadline_of(x)).min()
    }

    /// The step for an op in the current state, or `None` if the op doesn't apply
    fn resolve(&mut self, op: &ChannelOp) -> Option<Step> {
        let count = self.count();
        match op {
            ChannelOp::To(position, op) => {
                let position = position % count;
                self.stations[position]
                    .model
                    .resolve(op)
                    .map(|input| Step::To(position, input))
            }
            ChannelOp::ConfirmFor {
                awaited_by,
                sent_to,
                uns,
            } => {
                let awaited_by = awaited_by % count;
                let mut sent_to = sent_to % count;
                if sent_to == awaited_by {
                    sent_to = (sent_to + 1) % count;
                }
                let op = if *uns {
                    Op::UnsolicitedConfirm(ConfirmChoice::Expected)
                } else {
                    Op::SolicitedConfirm(ConfirmChoice::Expected)
                };
                self.stations[awaited_by]
                    .model
                    .resolve(&op)
                    .map(|input| Step::To(sent_to, input))
            }
            ChannelOp::Broadcast(mode, function) => {
                let seq = self.next_broadcast_seq;
                self.next_broadcast_seq = (seq + 1) % 16;
                Some(Step::Broadcast(
                    *mode,
                    Request {
                        seq,
                        function: function.clone(),
                    },
                ))
            }
            ChannelOp::Advance(choice) => {
                let until = self.deadline().map(|deadline| deadline - self.now);
                let ms = choice.ms(until, self.confirm_ms);
                let ms = match (choice, until) {
                    (AdvanceChoice::Millis(_), Some(1)) => ms.min(SHORT_TIMER_ADVANCE_MS),
                    _ => ms,
                };
                Some(Step::Advance(ms))
            }
            ChannelOp::Reconnect => Some(Step::Reconnect),
        }
    }
}

/// Give the step to the channel, and check what it did against the models
fn step(harness: &mut CoreHarness, channel: &mut Channel, step: &Step) {
    match step {
        // moves to each deadline on the way first
        Step::Advance(ms) => {
            let target = channel.now + ms;
            while let Some(due) = channel.deadline().filter(|due| *due <= target) {
                assert!(due > channel.now, "a deadline at {due} ms was missed");
                run(harness, channel, &Step::Advance(due - channel.now));
            }
            if channel.now < target {
                run(harness, channel, &Step::Advance(target - channel.now));
            }
        }
        step => run(harness, channel, step),
    }
}

/// Give the step, which crosses no deadline before its end, to the channel, and check what it
/// did against the models
fn run(harness: &mut CoreHarness, channel: &mut Channel, step: &Step) {
    let context = format!("{step:?} at {} ms", channel.now);
    let updates = give(harness, channel, step, &context);
    if let Step::Advance(ms) = step {
        channel.now += ms;
    }
    let now = channel.now;

    // each outstation's responses, and the link status requests; one instant's transmissions go
    // in the order the outstations were added
    let mut writes = vec![Vec::new(); channel.count()];
    let mut link_status = Vec::new();
    let mut previous: Option<(Duration, usize)> = None;
    while let Some(transmitted) = harness.pop_transmitted() {
        assert_eq!(
            transmitted.destination,
            EndpointAddress::raw(MASTER),
            "{context}"
        );
        let position = channel.position(transmitted.source);
        if let Some((at, before)) = previous.filter(|(at, _)| *at == transmitted.at) {
            assert!(
                before <= position,
                "{context}: {} sent after {} at {at:?}",
                transmitted.source,
                channel.stations[before].address
            );
        }
        previous = Some((transmitted.at, position));
        let at = u64::try_from(transmitted.at.as_millis()).unwrap();
        match transmitted.sent {
            Sent::Fragment(bytes) => writes[position].push((at, bytes)),
            Sent::LinkStatusRequest => link_status.push((position, at)),
        }
    }

    // each outstation's model gets its own responses, or there are none
    for ((position, writes), station) in writes.into_iter().enumerate().zip(&mut channel.stations) {
        let address = station.address;
        let callbacks = harness.drain_events_of(address);
        match step.input_of(position) {
            Some(input) => {
                let outcome = station.model.apply(&input, writes);
                assert_eq!(
                    callbacks, outcome.callbacks,
                    "{context}: callbacks of {address}"
                );
                assert_eq!(updates, outcome.updates, "{context}: updates of {address}");
            }
            None => {
                assert_eq!(writes, [], "{context}: responses of {address}");
                assert_eq!(callbacks, [], "{context}: callbacks of {address}");
            }
        }
    }

    // the first outstation added sends the keep-alive once it's due and the outstation is idle: it
    // has no unsolicited responses with a keep-alive, so it's idle after a step that left it idle
    // at this instant. A fragment from the master restarts the keep-alive
    let expected_link_status = match &mut channel.keep_alive {
        None => Vec::new(),
        Some(keep_alive) if step.is_from_master() => {
            keep_alive.next = now + keep_alive.period;
            Vec::new()
        }
        Some(keep_alive) if keep_alive.next <= now && channel.stations[0].model.is_idle() => {
            keep_alive.next = now + keep_alive.period;
            vec![(0, now)]
        }
        Some(_) => Vec::new(),
    };
    assert_eq!(link_status, expected_link_status, "{context}: link status");

    assert_eq!(
        harness.elapsed(),
        Duration::from_millis(now),
        "{context}: clock"
    );
    let deadline = harness
        .deadline()
        .map(|x| u64::try_from(x.to_elapsed().as_millis()).unwrap());
    assert_eq!(
        deadline,
        channel.deadline(),
        "{context}: deadline, each outstation's {:?}",
        (0..channel.count())
            .map(|x| channel.deadline_of(x))
            .collect::<Vec<_>>()
    );
}

/// Give the step to the harness, returning what an update did
fn give(
    harness: &mut CoreHarness,
    channel: &Channel,
    step: &Step,
    context: &str,
) -> Vec<UpdateInfo> {
    match step {
        // the harness started the session
        Step::Start | Step::Reconnect => {}
        Step::To(position, input) => {
            let address = channel.stations[*position].address;
            match input {
                Input::Update { kind, index, ids } => {
                    return harness
                        .transaction_on(address, |db| update_each(db, *kind, *index, ids.clone()));
                }
                Input::Request(request) => harness.send_to(address, &request.bytes()),
                Input::Confirm { uns: false, seq } => harness.send_to(address, &confirm(*seq)),
                Input::Confirm { uns: true, seq } => {
                    harness.send_to(address, &unsolicited_confirm(*seq));
                }
                input => panic!("{context}: not an input to one outstation: {input:?}"),
            }
        }
        Step::Broadcast(mode, request) => harness.send_broadcast(*mode, &request.bytes()),
        Step::Advance(ms) => harness.advance(Duration::from_millis(*ms)),
    }
    Vec::new()
}

fn check_channel(case: Case, ops: Vec<ChannelOp>) {
    let stations: Vec<_> = case
        .stations
        .iter()
        .map(|(address, setup)| {
            let mut config = config(*setup).outstation;
            config.session.outstation_address = EndpointAddress::raw(*address);
            (config, database(*setup))
        })
        .collect();
    let channel_config =
        ChannelConfig::default().keep_alive(case.keep_alive_ms.map(Period::from_millis));
    let mut outstation = TestOutstation::with_outstations(
        channel_config,
        OutstationTransport::stream(LinkErrorMode::Close),
        &stations,
    );
    let mut harness = outstation.begin();
    for (address, _) in &case.stations {
        harness.transaction_on(*address, add_points);
    }
    let mut channel = Channel::new(&case);

    step(&mut harness, &mut channel, &Step::Start);
    for op in &ops {
        if let Some(next) = channel.resolve(op) {
            if matches!(next, Step::Reconnect) {
                // the connection is lost, and the next begins another session
                drop(harness);
                harness = outstation.begin();
            }
            step(&mut harness, &mut channel, &next);
        }
    }

    // every event left is reported and confirmed exactly once, one outstation at a time
    for position in 0..channel.count() {
        let limit = channel.stations[position].model.drain_limit();
        for _ in 0..limit {
            let model = &mut channel.stations[position].model;
            let Some(op) = model.drain_op() else {
                break;
            };
            let input = model.resolve(&op).expect("the drain's inputs always apply");
            step(&mut harness, &mut channel, &Step::To(position, input));
        }
        let station = &channel.stations[position];
        assert!(
            station.model.drain_op().is_none(),
            "{} still holds events after {limit} inputs of the drain",
            station.address
        );
    }
    // and the harness checks that the outstations have nothing more to say when it drops
}

// ---------- generators ----------

/// a position in the order added, taken modulo the number of outstations
fn position() -> impl Strategy<Value = usize> {
    0usize..4
}

fn channel_op() -> impl Strategy<Value = ChannelOp> {
    let to = |op: BoxedStrategy<Op>| (position(), op).prop_map(|(x, op)| ChannelOp::To(x, op));
    prop_oneof![
        6 => to(update_op().boxed()),
        8 => to(function(5, 2).prop_map(Op::Request).boxed()),
        1 => to(function(5, 2).prop_map(Op::SameSeq).boxed()),
        1 => to(Just(Op::Repeat).boxed()),
        3 => to(confirm_choice().prop_map(Op::SolicitedConfirm).boxed()),
        3 => to(confirm_choice().prop_map(Op::UnsolicitedConfirm).boxed()),
        3 => (position(), position(), any::<bool>()).prop_map(|(awaited_by, sent_to, uns)| {
            ChannelOp::ConfirmFor {
                awaited_by,
                sent_to,
                uns,
            }
        }),
        2 => (broadcast_mode(), function(1, 1))
            .prop_map(|(mode, function)| ChannelOp::Broadcast(mode, function)),
        5 => advance_choice().prop_map(ChannelOp::Advance),
        1 => Just(ChannelOp::Reconnect),
    ]
}

/// Confirm an outstation's null unsolicited response and enable its unsolicited responses
fn start_unsolicited() -> impl Strategy<Value = Vec<ChannelOp>> {
    position().prop_map(|x| {
        vec![
            ChannelOp::To(x, Op::UnsolicitedConfirm(ConfirmChoice::Expected)),
            ChannelOp::To(x, Op::Request(Function::EnableUnsolicited([true; 3]))),
        ]
    })
}

/// Events at two outstations, a READ of every class at each at the same instant, and an advance
/// to the first of their confirm timeouts, which coincide when they share it
fn reads_at_one_instant() -> impl Strategy<Value = Vec<ChannelOp>> {
    (position(), update_op(), update_op()).prop_map(|(a, update_a, update_b)| {
        // the next outstation, whatever their number
        let b = a + 1;
        vec![
            ChannelOp::To(a, update_a),
            ChannelOp::To(b, update_b),
            ChannelOp::To(a, Op::Request(read_every_class())),
            ChannelOp::To(b, Op::Request(read_every_class())),
            ChannelOp::Advance(AdvanceChoice::AtDeadline),
        ]
    })
}

/// An event, which an outstation with unsolicited responses enabled reports and awaits the confirm
/// of, a READ, which it defers until the wait ends, the confirm it awaits sent to another, and then
/// to it
fn deferred_read() -> impl Strategy<Value = Vec<ChannelOp>> {
    (position(), position(), update_op(), read_function()).prop_map(|(x, other, update, read)| {
        vec![
            ChannelOp::To(x, update),
            ChannelOp::To(x, Op::Request(read)),
            ChannelOp::ConfirmFor {
                awaited_by: x,
                sent_to: other,
                uns: true,
            },
            ChannelOp::To(x, Op::UnsolicitedConfirm(ConfirmChoice::Expected)),
        ]
    })
}

/// about 12 to 24 ops
fn ops() -> impl Strategy<Value = Vec<ChannelOp>> {
    let run = prop_oneof![
        30 => channel_op().prop_map(|op| vec![op]),
        5 => start_unsolicited(),
        2 => reads_at_one_instant(),
        2 => deferred_read(),
    ];
    prop::collection::vec(run, 8..=16).prop_map(|runs| runs.concat())
}

/// the confirm timeout of the first outstation of a nested case, which answers READs
const NESTED_SOLICITED_MS: u64 = 11;
/// the confirm timeout of the second, which reports its events unsolicited
const NESTED_UNSOLICITED_MS: u64 = 5;

/// A case whose first two outstations, from `case`, reach an earlier solicited deadline nested in
/// an unsolicited confirm wait, while the first awaits a READ's confirm, then start the session
/// again, which returns the READ's event to the buffer.
///
/// A mandatory broadcast at 1 ms, the last fragment from the master before the keep-alive, if
/// any, falls due, makes every solicited response ask for a confirm. The second outstation reports
/// an event at 1 ms and awaits its confirm until 6 ms; at 5 ms its DELAY_MEASURE response awaits a
/// confirm until 10 ms, and the first outstation's READ response one until 16 ms. The unsolicited
/// retry at 6 ms awaits its confirm until 11 ms, after the solicited confirm's 10 ms
fn nested(mut case: Case) -> (Case, Vec<ChannelOp>) {
    case.stations[0].1 = Setup {
        confirm_ms: NESTED_SOLICITED_MS,
        ..solicited_only()
    };
    case.stations[1].1 = Setup {
        confirm_ms: NESTED_UNSOLICITED_MS,
        ..unsolicited_with_retries(Some(2))
    };
    let ops = vec![
        ChannelOp::To(1, Op::UnsolicitedConfirm(ConfirmChoice::Expected)),
        ChannelOp::To(1, Op::Request(Function::EnableUnsolicited([true; 3]))),
        ChannelOp::Advance(AdvanceChoice::Millis(1)),
        ChannelOp::Broadcast(BroadcastConfirmMode::Mandatory, Function::ClearRestart),
        ChannelOp::To(0, class_1_events(1)),
        ChannelOp::To(1, class_1_events(1)),
        ChannelOp::Advance(AdvanceChoice::Millis(NESTED_UNSOLICITED_MS - 1)),
        ChannelOp::To(1, probe()),
        ChannelOp::To(0, class_1_read()),
        // the retry, then the solicited confirm's timeout
        ChannelOp::Advance(AdvanceChoice::AtDeadline),
        ChannelOp::Advance(AdvanceChoice::AtDeadline),
        ChannelOp::Reconnect,
        ChannelOp::To(0, probe()),
    ];
    (case, ops)
}

/// Two to four outstations, added in a shuffled order, without a hold. Half the cases share a
/// confirm timeout and half a retry delay. Half have a keep-alive, and then the first outstation
/// added has no unsolicited responses
fn case() -> impl Strategy<Value = Case> {
    (2usize..=4)
        .prop_flat_map(|count| {
            (
                Just(ADDRESSES[..count].to_vec()).prop_shuffle(),
                prop::collection::vec((setup(), prop::bool::weighted(0.5)), count),
                prop_oneof![
                    Just(None),
                    prop_oneof![Just(1u64), 2u64..3000].prop_map(Some)
                ],
                prop_oneof![Just(None), (1u64..3000).prop_map(Some)],
                prop_oneof![Just(None), (1u64..3000).prop_map(Some)],
            )
        })
        .prop_map(|(addresses, setups, confirm_ms, retry_ms, keep_alive_ms)| {
            let stations = addresses
                .into_iter()
                .zip(setups)
                .enumerate()
                .map(|(position, (address, (mut setup, broadcast)))| {
                    setup.hold_ms = None;
                    setup.count = None;
                    setup.broadcast = broadcast;
                    setup.confirm_ms = confirm_ms.unwrap_or(setup.confirm_ms);
                    setup.retry_ms = retry_ms.unwrap_or(setup.retry_ms);
                    // distinct from the confirm timeout, so that the two can't be confused
                    if setup.retry_ms == setup.confirm_ms {
                        setup.retry_ms += 1;
                    }
                    if position == 0 && keep_alive_ms.is_some() {
                        setup.unsolicited = false;
                    }
                    (address, setup)
                })
                .collect();
            Case {
                stations,
                keep_alive_ms,
            }
        })
}

/// A case and its ops: in one case in eight, the ops start with the nested deadline's
fn case_and_ops() -> impl Strategy<Value = (Case, Vec<ChannelOp>)> {
    prop_oneof![
        7 => (case(), ops()),
        1 => (case(), ops()).prop_map(|(case, ops)| {
            let (case, prefix) = nested(case);
            (case, [prefix, ops].concat())
        }),
    ]
}

proptest! {
    #![proptest_config(crate::util::test_support::proptest_config(64))]

    #[test]
    fn a_channel_runs_each_outstation_on_its_own((case, ops) in case_and_ops()) {
        check_channel(case, ops);
    }
}
