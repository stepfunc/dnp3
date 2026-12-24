// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What a task does with link-layer messages and with fragments that aren't its response, as raw
//! frames reach the core: a link status request answered only by the outstation's LINK_STATUS, an
//! application task that ignores link-layer messages, malformed fragments from other outstations,
//! and another association's responses while a link status request waits
//!
//! Every case runs with the core decoding nothing and everything, since decoding reads the frames
//! and fragments these feed it.

use core::time::Duration;

use crate::app::{FunctionCode, Sequence};
use crate::decode::{AppDecodeLevel, DecodeLevel, LinkDecodeLevel, TransportDecodeLevel};
use crate::driver::PhysAddr;
use crate::link::header::{ControlField, Header};
use crate::link::{test_data, EndpointAddress};
use crate::master::association::AssociationConfig;
use crate::master::error::TaskErrorDetail;
use crate::master::session::core_harness::{
    create_association, link_status_from, response_frames, MasterHarness, TestMaster,
};
use crate::master::test_fixtures::Slot;
use crate::master::tests::harness::requests::{
    class_0, class_0_request, empty_response, unsol_confirm, unsol_null, unsol_with_data,
};
use crate::master::tests::harness::{AssocInfoEvent, ReadEvent, TestApp, OTHER};
use crate::master::{ReadType, TaskError, TaskType};
use crate::transport::sequence::Sequence as TransportSequence;
use crate::util::test_support::named_case;

const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);
const MASTER: EndpointAddress = EndpointAddress::raw(1);

/// REQUEST_LINK_STATUS from an outstation (DIR = 0, PRM = 1)
const REQUEST_LINK_STATUS: u8 = 0x49;

/// The master's LINK_STATUS reply to [`OUTSTATION`]'s REQUEST_LINK_STATUS: its control octet and
/// addresses
const LINK_STATUS_REPLY: [u8; 5] = [0x8B, 0x00, 0x04, 0x01, 0x00];

/// How much the core decodes: nothing, and everything
const LEVELS: [DecodeLevel; 2] = [
    DecodeLevel {
        application: AppDecodeLevel::Nothing,
        transport: TransportDecodeLevel::Nothing,
        link: LinkDecodeLevel::Nothing,
    },
    DecodeLevel {
        application: AppDecodeLevel::ObjectValues,
        transport: TransportDecodeLevel::Payload,
        link: LinkDecodeLevel::Payload,
    },
];

/// Run `test` once at each of [`LEVELS`], naming the level if it fails
fn at_each_level<F: Fn(DecodeLevel)>(test: F) {
    for level in LEVELS {
        named_case(format!("{level:?}"), || test(level));
    }
}

/// A session of `master`, which has one association to [`OUTSTATION`] that runs no automatic
/// tasks, decoding at `level`
fn harness(master: &mut TestMaster, level: DecodeLevel) -> MasterHarness<'_> {
    let mut harness = master.begin();
    harness.set_decode_level(level);
    harness
}

/// A whole fragment from `source` in one frame, the first of its transport sequence
fn fragment(source: EndpointAddress, data: &[u8]) -> Vec<u8> {
    response_frames(source, &mut TransportSequence::default(), data)
}

/// A frame from `source` to the master with `control`, without data
fn header_only(source: EndpointAddress, control: u8) -> Vec<u8> {
    let header = Header::new(ControlField::from(control), MASTER.wrap(), source.wrap());
    test_data::header_only(header)
}

/// Fragments that aren't valid responses: one too short for the IIN, and a solicited response with
/// the UNS bit
const MALFORMED: [&[u8]; 2] = [&[0xC0, 0x81, 0x00], &[0xD0, 0x81, 0x00, 0x00]];

/// The kinds of task, which each wait for their own kind of reply
#[derive(Copy, Clone, Debug)]
enum Kind {
    Read,
    NonRead,
    LinkStatus,
}

const KINDS: [Kind; 3] = [Kind::Read, Kind::NonRead, Kind::LinkStatus];

/// The outcome of a task, once it completes
struct Pending(Box<dyn Fn() -> Option<Result<(), TaskError>>>);

impl Pending {
    fn new<T: 'static>(slot: Slot<Result<T, TaskError>>) -> Self {
        Self(Box::new(move || {
            slot.take().map(|result| result.map(|_| ()))
        }))
    }

    fn take(&self) -> Option<Result<(), TaskError>> {
        (self.0)()
    }
}

impl Kind {
    /// Start the task and expect what it sends
    fn start(self, harness: &mut MasterHarness) -> Pending {
        match self {
            Kind::Read => {
                let pending = Pending::new(harness.read(class_0()));
                harness.expect_write(&class_0_request(Sequence::new(0)));
                pending
            }
            Kind::NonRead => {
                let pending = Pending::new(harness.cold_restart());
                harness.expect_write(&[0xC0, 0x0D]);
                pending
            }
            Kind::LinkStatus => {
                let pending = Pending::new(harness.check_link_status());
                harness.expect_link_status_request();
                pending
            }
        }
    }

    /// The task type and function code the association is told about, if the task is reported
    fn reported(self) -> Option<(TaskType, FunctionCode)> {
        match self {
            Kind::Read => Some((TaskType::UserRead, FunctionCode::Read)),
            Kind::NonRead => Some((TaskType::Restart, FunctionCode::ColdRestart)),
            Kind::LinkStatus => None,
        }
    }

    /// What the association is told when the task starts
    fn start_events(self) -> Vec<AssocInfoEvent> {
        self.reported()
            .map(|(task_type, function)| {
                AssocInfoEvent::TaskStart(task_type, function, Sequence::new(0))
            })
            .into_iter()
            .collect()
    }

    /// What the association is told when the task succeeds
    fn success_events(self) -> Vec<AssocInfoEvent> {
        self.reported()
            .map(|(task_type, function)| {
                AssocInfoEvent::TaskSuccess(task_type, function, Sequence::new(0))
            })
            .into_iter()
            .collect()
    }

    /// The frame from the outstation that completes the task
    fn reply(self) -> Vec<u8> {
        match self {
            Kind::Read => fragment(OUTSTATION, &empty_response(Sequence::new(0))),
            Kind::NonRead => fragment(
                OUTSTATION,
                &[0xC0, 0x81, 0x00, 0x00, 52, 1, 0x07, 1, 0x02, 0x00],
            ),
            Kind::LinkStatus => link_status_from(OUTSTATION),
        }
    }
}

/// Feed `harness` `bytes`, which must have the core write no link-layer reply
fn receive(harness: &mut MasterHarness, bytes: &[u8]) {
    assert_eq!(harness.receive_raw(bytes, PhysAddr::NONE), []);
}

/// A link frame that isn't the outstation's reply to a link status request
#[derive(Copy, Clone, Debug)]
enum WrongFrame {
    /// LINK_STATUS from another outstation
    OtherSource,
    /// REQUEST_LINK_STATUS from the outstation itself, which the link layer answers
    Request,
}

const WRONG_FRAMES: [WrongFrame; 2] = [WrongFrame::OtherSource, WrongFrame::Request];

impl WrongFrame {
    /// Deliver the frame to the master, checking any reply it writes
    fn deliver(self, harness: &mut MasterHarness) {
        match self {
            WrongFrame::OtherSource => receive(harness, &link_status_from(OTHER)),
            WrongFrame::Request => expect_link_status_reply(harness),
        }
    }
}

/// Deliver REQUEST_LINK_STATUS from the outstation, which the link layer answers
fn expect_link_status_reply(harness: &mut MasterHarness) {
    let replies = harness.receive_raw(
        &header_only(OUTSTATION, REQUEST_LINK_STATUS),
        PhysAddr::NONE,
    );
    let [(reply, destination)] = replies.as_slice() else {
        panic!("expected one reply: {replies:?}");
    };
    assert_eq!(reply[3..8], LINK_STATUS_REPLY);
    assert_eq!(*destination, PhysAddr::NONE);
}

// catches a link status request completed by a link-layer message that isn't its reply: a
// LINK_STATUS from another outstation, or the outstation's own request
#[test]
fn link_status_request_ignores_other_link_layer_messages_and_times_out() {
    at_each_level(|level| {
        for frame in WRONG_FRAMES {
            let mut master = create_association(AssociationConfig::quiet());
            let mut harness = harness(&mut master, level);
            let task = Kind::LinkStatus.start(&mut harness);
            frame.deliver(&mut harness);
            assert_eq!(task.take(), None, "{frame:?}");
            harness.advance(Duration::from_secs(1));
            assert_eq!(
                task.take(),
                Some(Err(TaskErrorDetail::ResponseTimeout.into())),
                "{frame:?}"
            );
        }
    });
}

// catches a link status request that a link-layer message that isn't its reply ends, so its reply
// finds nothing waiting
#[test]
fn link_status_request_succeeds_on_the_reply_after_other_link_layer_messages() {
    at_each_level(|level| {
        let mut master = create_association(AssociationConfig::quiet());
        let mut harness = harness(&mut master, level);
        let task = Kind::LinkStatus.start(&mut harness);
        for frame in WRONG_FRAMES {
            frame.deliver(&mut harness);
        }
        assert_eq!(task.take(), None);
        receive(&mut harness, &link_status_from(OUTSTATION));
        assert_eq!(task.take(), Some(Ok(())));
    });
}

// catches a link status request that a fragment from its outstation, which may have crossed the
// request, completes or fails, so its reply finds nothing waiting, or gives more time, and an
// unsolicited response that isn't processed and confirmed while it waits
#[test]
fn link_status_request_succeeds_on_the_reply_after_fragments() {
    at_each_level(|level| {
        let mut master = create_association(AssociationConfig::quiet());
        let mut harness = harness(&mut master, level);
        let task = Kind::LinkStatus.start(&mut harness);
        let deadline = harness.deadline();
        harness.advance(Duration::from_millis(500));
        let empty = empty_response(Sequence::new(0));
        // a solicited response, one too short to be a response, and one with the UNS bit
        for data in [empty.as_slice(), MALFORMED[0], MALFORMED[1]] {
            receive(&mut harness, &fragment(OUTSTATION, data));
            assert_eq!(task.take(), None, "{data:?}");
        }
        receive(
            &mut harness,
            &fragment(OUTSTATION, &unsol_null(Sequence::new(3), false)),
        );
        harness.expect_write(&unsol_confirm(Sequence::new(3)));
        assert_eq!(
            harness.assoc_events.pop(),
            [AssocInfoEvent::Unsolicited(false, Sequence::new(3))]
        );
        assert_eq!(task.take(), None);
        assert_eq!(harness.deadline(), deadline);

        receive(&mut harness, &link_status_from(OUTSTATION));
        assert_eq!(task.take(), Some(Ok(())));
    });
}

// catches an application task that a link-layer message completes or fails, and a REQUEST_LINK_STATUS
// the link layer doesn't answer while the task waits
#[test]
fn application_tasks_ignore_link_layer_messages() {
    at_each_level(|level| {
        for kind in [Kind::Read, Kind::NonRead] {
            let mut master = create_association(AssociationConfig::quiet());
            let mut harness = harness(&mut master, level);
            let task = kind.start(&mut harness);

            receive(&mut harness, &link_status_from(OUTSTATION));
            expect_link_status_reply(&mut harness);
            assert_eq!(task.take(), None, "{kind:?}");

            receive(&mut harness, &kind.reply());
            assert_eq!(task.take(), Some(Ok(())), "{kind:?}");
        }
    });
}

// catches a task that a malformed fragment from another outstation fails, or that answers or
// reports it
#[test]
fn tasks_ignore_malformed_fragments_from_other_outstations() {
    at_each_level(|level| {
        for kind in KINDS {
            for malformed in MALFORMED {
                let mut master = create_association(AssociationConfig::quiet());
                let mut harness = harness(&mut master, level);
                let task = kind.start(&mut harness);
                assert_eq!(harness.assoc_events.pop(), kind.start_events(), "{kind:?}");

                receive(&mut harness, &fragment(OTHER, malformed));
                assert_eq!(task.take(), None, "{kind:?} {malformed:?}");
                harness.expect_nothing_sent();
                assert_eq!(harness.assoc_events.pop(), [], "{kind:?} {malformed:?}");

                receive(&mut harness, &kind.reply());
                assert_eq!(task.take(), Some(Ok(())), "{kind:?} {malformed:?}");
                assert_eq!(
                    harness.assoc_events.pop(),
                    kind.success_events(),
                    "{kind:?} {malformed:?}"
                );
            }
        }
    });
}

// catches a link status request that another outstation's response ends, and that outstation's
// unsolicited response not processed by its own association, or confirmed to the wrong one
#[test]
fn link_status_request_processes_responses_from_another_outstation_and_keeps_waiting() {
    at_each_level(|level| {
        let mut master = create_association(AssociationConfig::quiet());
        let mut harness = harness(&mut master, level);
        let app = TestApp::new();
        let mut read_events = app.read_events();
        let mut info_events = app.assoc_events();
        harness
            .add_association(OTHER, AssociationConfig::quiet(), app)
            .unwrap();
        let task = Kind::LinkStatus.start(&mut harness);

        // a solicited response, which is ignored
        receive(
            &mut harness,
            &fragment(OTHER, &empty_response(Sequence::new(0))),
        );
        // an unsolicited response, which is processed by the other association and confirmed to it
        receive(
            &mut harness,
            &fragment(OTHER, &unsol_with_data(Sequence::new(3), 7, false)),
        );
        harness.expect_write_to(OTHER, &unsol_confirm(Sequence::new(3)));
        assert_eq!(
            read_events.pop(),
            [
                ReadEvent::BeginFragment(ReadType::Unsolicited),
                ReadEvent::AnalogInput,
                ReadEvent::EndFragment(ReadType::Unsolicited),
            ]
        );
        assert_eq!(
            info_events.pop(),
            [AssocInfoEvent::Unsolicited(false, Sequence::new(3))]
        );
        assert_eq!(task.take(), None);
        harness.expect_nothing_sent();

        receive(&mut harness, &Kind::LinkStatus.reply());
        assert_eq!(task.take(), Some(Ok(())));
    });
}
