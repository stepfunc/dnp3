// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Unsolicited responses: a valid one is processed and confirmed, a duplicate of the last one
//! accepted is confirmed again without processing, and an invalid one is discarded without
//! processing or confirming it

use crate::app::{ControlField, Iin, Sequence};
use crate::driver::PhysAddr;
use crate::master::association::AssociationConfig;
use crate::master::session::core_harness::{
    create_association, response_frames, MasterHarness, TestMaster,
};
use crate::master::test_objects::{RELATIVE_TIME_EVENT, SYNCHRONIZED_CTO, TRUNCATED_ANALOG_EVENT};
use crate::master::tests::harness::requests::{
    analog_event, class_0, class_0_request, empty_response, response, unsol_confirm, unsol_null,
    unsol_with_data,
};
use crate::master::tests::harness::{AssocInfoEvent, ReadEvent};
use crate::master::tests::outcomes::OUTSTATION;
use crate::master::ReadType;
use crate::transport::sequence::Sequence as TransportSequence;
use crate::util::test_support::named_case;

fn unsol_with_objects(seq: Sequence, objects: &[&[u8]]) -> Vec<u8> {
    response(
        ControlField::unsolicited_response(seq),
        Iin::default(),
        &objects.concat(),
    )
}

fn fragment(events: &[ReadEvent]) -> Vec<ReadEvent> {
    let mut fragment = vec![ReadEvent::BeginFragment(ReadType::Unsolicited)];
    fragment.extend_from_slice(events);
    fragment.push(ReadEvent::EndFragment(ReadType::Unsolicited));
    fragment
}

/// A master with an association with the default startup
fn started_master() -> TestMaster {
    create_association(AssociationConfig::default())
}

/// Process an unsolicited response that the master must discard, then a valid one. The confirm of
/// the valid one is the next write, so the discarded one wasn't confirmed
fn expect_discarded(harness: &mut MasterHarness, response: &[u8]) {
    harness.process_response(response);

    let next = Sequence::new(10);
    harness.respond_and_expect(&unsol_with_data(next, 42, false), &unsol_confirm(next));

    assert_eq!(
        harness.read_events.pop(),
        fragment(&[ReadEvent::AnalogInput])
    );
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::Unsolicited(false, next)]
    );
}

/// An unsolicited response that must be discarded, and how often the outstation sends it
struct Discarded {
    name: &'static str,
    response: Vec<u8>,
    sends: usize,
}

// catches an invalid unsolicited response that is confirmed, or delivers any of its measurements,
// including the valid ones before the header that makes it invalid, and an outstation's retry of
// one taken for a duplicate of an accepted response
#[test]
fn invalid_unsolicited_responses_are_discarded_without_confirm() {
    let seq = Sequence::new(3);
    let mut valid_then_invalid = unsol_with_data(seq, 42, false);
    valid_then_invalid.extend_from_slice(RELATIVE_TIME_EVENT);
    let cases = [
        Discarded {
            name: "malformed, then retried",
            response: unsol_with_objects(seq, &[TRUNCATED_ANALOG_EVENT]),
            sends: 2,
        },
        Discarded {
            name: "relative time without a CTO, then retried",
            response: unsol_with_objects(seq, &[RELATIVE_TIME_EVENT]),
            sends: 2,
        },
        Discarded {
            name: "valid measurements, then relative time without a CTO",
            response: valid_then_invalid,
            sends: 1,
        },
    ];

    for case in cases {
        named_case(case.name, || {
            let mut master = started_master();
            let (mut harness, _) = master.started();
            for _ in 1..case.sends {
                harness.process_response(&case.response);
            }
            expect_discarded(&mut harness, &case.response);
        });
    }
}

/// A valid unsolicited response's objects, and the callbacks they make
struct Processed<'a> {
    name: &'static str,
    objects: &'a [&'a [u8]],
    events: &'static [ReadEvent],
}

// catches a valid unsolicited response that isn't confirmed, reported as another kind of read, or
// whose callbacks don't match its headers: none for a null response, an analog input for an analog
// event, a binary input for relative time after a CTO, and one call per header for empty relative
// time headers, which need no CTO
#[test]
fn valid_unsolicited_responses_are_processed_and_confirmed() {
    let analog = analog_event(0x00, 7);
    // g2v3 and g4v3 with a count of 0, with a one-byte then a two-byte count and prefix
    let empty_relative_time: [&[u8]; 4] = [
        &[0x02, 0x03, 0x17, 0x00],
        &[0x04, 0x03, 0x17, 0x00],
        &[0x02, 0x03, 0x28, 0x00, 0x00],
        &[0x04, 0x03, 0x28, 0x00, 0x00],
    ];
    let cases = [
        Processed {
            name: "null",
            objects: &[],
            events: &[],
        },
        Processed {
            name: "an analog input event",
            objects: &[&analog],
            events: &[ReadEvent::AnalogInput],
        },
        Processed {
            name: "relative time after a CTO",
            objects: &[SYNCHRONIZED_CTO, RELATIVE_TIME_EVENT],
            events: &[ReadEvent::BinaryInput],
        },
        Processed {
            name: "empty relative time headers without a CTO",
            objects: &empty_relative_time,
            events: &[
                ReadEvent::BinaryInput,
                ReadEvent::DoubleBitBinaryInput,
                ReadEvent::BinaryInput,
                ReadEvent::DoubleBitBinaryInput,
            ],
        },
    ];

    for case in cases {
        named_case(case.name, || {
            let mut master = started_master();
            let (mut harness, _) = master.started();
            let seq = Sequence::new(3);

            harness.respond_and_expect(&unsol_with_objects(seq, case.objects), &unsol_confirm(seq));

            assert_eq!(harness.read_events.pop(), fragment(case.events));
            assert_eq!(
                harness.assoc_events.pop(),
                [AssocInfoEvent::Unsolicited(false, seq)]
            );
        });
    }
}

// catches a duplicate that is processed again or not confirmed, and a response taken for a
// duplicate when only its sequence or only its data matches the last one accepted
#[test]
fn duplicate_unsolicited_response_is_confirmed_without_processing() {
    let mut master = started_master();
    let (mut harness, _) = master.started();
    let seq = Sequence::new(3);

    harness.respond_and_expect(&unsol_with_data(seq, 42, false), &unsol_confirm(seq));
    harness.respond_and_expect(&unsol_with_data(seq, 42, false), &unsol_confirm(seq));

    assert_eq!(
        harness.read_events.pop(),
        fragment(&[ReadEvent::AnalogInput])
    );
    assert_eq!(
        harness.assoc_events.pop(),
        [
            AssocInfoEvent::Unsolicited(false, seq),
            AssocInfoEvent::Unsolicited(true, seq)
        ]
    );

    // the same sequence with different data, then the same data with a different sequence, aren't
    // duplicates
    let next = Sequence::new(4);
    for (seq, value) in [(seq, 43), (next, 43)] {
        named_case(format!("{seq:?} {value}"), || {
            harness.respond_and_expect(&unsol_with_data(seq, value, false), &unsol_confirm(seq));
            assert_eq!(
                harness.read_events.pop(),
                fragment(&[ReadEvent::AnalogInput])
            );
            assert_eq!(
                harness.assoc_events.pop(),
                [AssocInfoEvent::Unsolicited(false, seq)]
            );
        });
    }
}

// catches an invalid response that replaces the last accepted one, so a retry of the accepted one
// is processed again instead of confirmed as a duplicate
#[test]
fn invalid_unsolicited_response_does_not_replace_the_last_accepted_one() {
    let mut master = started_master();
    let (mut harness, _) = master.started();
    let accepted = Sequence::new(3);

    harness.respond_and_expect(
        &unsol_with_data(accepted, 42, false),
        &unsol_confirm(accepted),
    );
    harness.process_response(&unsol_with_objects(
        Sequence::new(4),
        &[TRUNCATED_ANALOG_EVENT],
    ));
    // the next write confirms the duplicate, so the invalid response wasn't confirmed
    harness.respond_and_expect(
        &unsol_with_data(accepted, 42, false),
        &unsol_confirm(accepted),
    );

    assert_eq!(
        harness.read_events.pop(),
        fragment(&[ReadEvent::AnalogInput])
    );
    assert_eq!(
        harness.assoc_events.pop(),
        [
            AssocInfoEvent::Unsolicited(false, accepted),
            AssocInfoEvent::Unsolicited(true, accepted)
        ]
    );
}

// catches a CTO kept from one unsolicited response for the relative times of the next
#[test]
fn cto_in_a_previous_unsolicited_response_does_not_apply() {
    let mut master = started_master();
    let (mut harness, _) = master.started();
    let seq = Sequence::new(3);

    harness.respond_and_expect(
        &unsol_with_objects(seq, &[SYNCHRONIZED_CTO]),
        &unsol_confirm(seq),
    );
    assert_eq!(harness.read_events.pop(), fragment(&[]));
    assert_eq!(
        harness.assoc_events.pop(),
        [AssocInfoEvent::Unsolicited(false, seq)]
    );

    expect_discarded(
        &mut harness,
        &unsol_with_objects(Sequence::new(4), &[RELATIVE_TIME_EVENT]),
    );
}

// catches an unsolicited response without CON that is confirmed, or isn't processed
#[test]
fn unsolicited_response_without_con_is_processed_without_confirm() {
    let mut master = started_master();
    let (mut harness, _) = master.started();
    let seq = Sequence::new(3);
    let mut response = unsol_with_data(seq, 42, false);
    let control = ControlField::from(response[0]);
    response[0] = ControlField {
        con: false,
        ..control
    }
    .to_u8();

    harness.process_response(&response);
    // the next write confirms the next response, so the first one wasn't confirmed
    let next = Sequence::new(4);
    harness.respond_and_expect(&unsol_with_data(next, 43, false), &unsol_confirm(next));

    let mut events = fragment(&[ReadEvent::AnalogInput]);
    events.extend(fragment(&[ReadEvent::AnalogInput]));
    assert_eq!(harness.read_events.pop(), events);
    assert_eq!(
        harness.assoc_events.pop(),
        [
            AssocInfoEvent::Unsolicited(false, seq),
            AssocInfoEvent::Unsolicited(false, next)
        ]
    );
}

// catches input taken while a confirm is staged: the read's response, which arrived in the same
// read as an unsolicited response that asks to be confirmed, would be taken before the confirm is
// written, while no task waits for it, and dropped, and the read would time out
#[test]
fn a_response_read_with_an_unsolicited_response_answers_the_read_after_the_confirm() {
    let mut master = create_association(AssociationConfig::quiet());
    let mut harness = master.begin();
    let read = harness.read(class_0());
    harness.expect_write(&class_0_request(Sequence::default()));
    let unsolicited = Sequence::default();
    let mut seq = TransportSequence::default();
    let bytes = [
        response_frames(OUTSTATION, &mut seq, &unsol_null(unsolicited, false)),
        response_frames(OUTSTATION, &mut seq, &empty_response(Sequence::default())),
    ]
    .concat();

    assert_eq!(harness.receive_raw(&bytes, PhysAddr::NONE), []);
    harness.expect_write(&unsol_confirm(unsolicited));
    assert_eq!(read.take(), Some(Ok(())));
}
