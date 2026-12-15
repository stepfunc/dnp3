// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Cases a correct master passes, which a harness that mistakes what the master owes or may do
//! would fail

use super::case::{
    Answer, AssociationCase, Body, Case, ClassesCase, Command, CommandCase, FileAnswer,
    FileReadCase, LinkControl, Manage, MasterCase, Object, Op, Part, ReadHeader, Reason, Respond,
    Source, Station, To, Unsolicited, UserRequest, MASTER, STATIONS,
};
use super::harness::run;
use crate::wire::{encode_frame, PRM, REQUEST_LINK_STATUS};

fn association() -> AssociationCase {
    AssociationCase {
        response_timeout: 50,
        disable_unsolicited: 0,
        enable_unsolicited: 0,
        integrity: ClassesCase {
            class0: false,
            events: 0,
        },
        auto_time_sync: None,
        retry: (0, 0),
        keep_alive: None,
        overflow_scan: false,
        event_scan: 0,
        max_queued: 3,
        polls: Vec::new(),
    }
}

fn case(ops: Vec<Op>) -> Case {
    Case {
        master: MasterCase {
            small_tx: false,
            large_rx: false,
            zero_length_strings: false,
            close_on_error: false,
            wall: None,
            log: None,
        },
        associations: [Some(association()), None, None],
        ops,
    }
}

fn respond(body: Body) -> Op {
    Op::Respond(Respond {
        from: Source::Requested,
        part: Part::Only,
        con: false,
        seq: None,
        iin: None,
        function: None,
        destination: None,
        body,
        abort: false,
    })
}

/// An answer to a file request: the file opened with the harness's handle, and a last block
/// of two bytes
fn file_answer() -> Body {
    Body::Answer(Answer {
        status: None,
        status_at: 0,
        edit: None,
        delay: 0,
        file: FileAnswer {
            handle: None,
            block: None,
            last: true,
            auth_key: 0,
            size: 10,
            max_block_size: 100,
            data: vec![9, 9],
            entries: None,
            text: Vec::new(),
        },
        objects: Vec::new(),
    })
}

fn read_file() -> Op {
    Op::User {
        to: To::Station(Station::First),
        request: UserRequest::ReadFile {
            path: "a".to_string(),
            config: FileReadCase {
                max_block_size: 100,
                max_file_size: None,
                credentials: None,
            },
            abort_open: false,
            abort_block: None,
        },
    }
}

// catches a ledger that takes file blocks only from the harness's answers: objects of any
// bytes may hold one, which the master gives the file reader
#[test]
fn a_file_block_may_come_in_objects_the_harness_did_not_encode() {
    // the last block 0 of the file the harness opens, with two bytes
    let block = vec![
        70, 5, 0x5B, 1, 10, 0, 0xA1, 0xE5, 0x17, 0x0F, 0, 0, 0, 0x80, 9, 9,
    ];
    run(&case(vec![
        read_file(),
        respond(file_answer()),
        respond(Body::Objects(vec![Object::Raw(block)])),
    ]));
}

/// A run that reads `frames` link status requests from the first outstation, at most `read_size`
/// bytes plus 1 at a time
fn link_status_requests(frames: usize, read_size: Option<u8>) {
    let mut bytes = Vec::new();
    for _ in 0..frames {
        encode_frame(
            PRM | REQUEST_LINK_STATUS,
            MASTER,
            STATIONS[0],
            &[],
            &mut bytes,
        );
    }
    run(&case(vec![Op::ReadSize(read_size), Op::Bytes(bytes)]));
}

// catches a poll budget that counts the bytes read rather than the frames: each byte read alone
// costs a poll, and each frame a reply
#[test]
fn the_poll_budget_allows_frames_read_a_byte_at_a_time() {
    link_status_requests(200, Some(0));
}

#[test]
fn the_poll_budget_allows_frames_read_at_once() {
    link_status_requests(200, None);
}

/// The outstation of the scenarios below
const A: Station = Station::First;

/// The user request `request` to [`A`]
fn user(request: UserRequest) -> Op {
    Op::User {
        to: To::Station(A),
        request,
    }
}

/// A read of every class
fn read() -> Op {
    user(UserRequest::Read(vec![ReadHeader::Classes(ClassesCase {
        class0: true,
        events: 7,
    })]))
}

/// A read of every class, with a reader of its own
fn read_with() -> Op {
    user(UserRequest::ReadWith(vec![ReadHeader::Classes(
        ClassesCase {
            class0: true,
            events: 7,
        },
    )]))
}

/// An operate of 60 CROBs, which takes several frames, with a SELECT first if `sbo`
fn big_operate(sbo: bool) -> Op {
    let commands = (0..60u16)
        .map(|index| CommandCase {
            command: Command::Crob {
                control: 1,
                count: 1,
                on_time: 100,
                off_time: 100,
            },
            index: 1000 + index,
            narrow: false,
            new_header: false,
        })
        .collect();
    user(UserRequest::Operate {
        select_before_operate: sbo,
        commands,
    })
}

/// An answer to whatever the master asked, with four binary inputs with flags if it's a read
fn answer() -> Body {
    Body::Answer(Answer {
        status: None,
        status_at: 0,
        edit: None,
        delay: 0,
        file: FileAnswer {
            handle: None,
            block: None,
            last: true,
            auth_key: 0,
            size: 10,
            max_block_size: 100,
            data: vec![9, 9],
            entries: None,
            text: Vec::new(),
        },
        objects: vec![Object::Measurements {
            variation: 1,
            qualifier: None,
            start: 3,
            count: 4,
            data: vec![0x81, 0x01],
        }],
    })
}

/// A response from [`A`] that is `part` of the answer, asks for a confirm if `con`, has the
/// sequence offset `seq`, and aborts the read on it if `abort`
fn respond_with(part: Part, con: bool, seq: Option<u8>, abort: bool) -> Op {
    Op::Respond(Respond {
        from: Source::Station(A),
        part,
        con,
        seq,
        iin: None,
        function: None,
        destination: None,
        body: answer(),
        abort,
    })
}

/// An unsolicited response from [`A`] with the last one's sequence if `repeat`, and two binary
/// input events, each with the flags octet `value`
fn unsolicited(repeat: bool, value: u8) -> Op {
    Op::Unsolicited(Unsolicited {
        from: Source::Station(A),
        no_confirm: false,
        repeat,
        seq_offset: None,
        iin: None,
        fuzzed: None,
        objects: vec![Object::Measurements {
            variation: 2,
            qualifier: None,
            start: 3,
            count: 2,
            data: vec![value],
        }],
        abort: false,
    })
}

/// The association with [`A`] removed
fn remove() -> Op {
    Op::Manage(Manage::RemoveAssociation(A))
}

/// An association with [`A`] added
fn add() -> Op {
    Op::Manage(Manage::AddAssociation {
        station: A,
        config: association(),
    })
}

/// The session ended for `reason`
fn end(reason: Reason) -> Op {
    Op::EndSession { reason, gap: 10 }
}

/// `seconds` passing
fn advance(seconds: u8) -> Op {
    Op::Advance { seconds, millis: 0 }
}

/// A link frame from [`A`] with `control`
fn link(control: LinkControl) -> Op {
    Op::LinkFrame {
        from: Source::Station(A),
        control,
    }
}

// catches a harness that keeps a transmission the master stopped, or the fragment it began, or
// the task that sent it, once the association it went to is removed
#[test]
fn stop_then_remove_then_readd() {
    for stop in 0..5 {
        for sbo in [false, true] {
            run(&case(vec![
                read(),
                respond_with(Part::Only, true, None, false),
                Op::Stop(stop),
                big_operate(sbo),
                remove(),
                add(),
                read(),
                respond_with(Part::Only, true, None, false),
                unsolicited(false, 0x81),
                advance(20),
            ]));
        }
    }
}

// catches a harness that forgets the sequence of a request the master stopped sending when the
// session ended
#[test]
fn stop_then_end_session() {
    for stop in 0..5 {
        for reason in [Reason::Disconnected, Reason::Dropped, Reason::Shutdown] {
            run(&case(vec![
                read(),
                respond_with(Part::Only, true, None, false),
                Op::Stop(stop),
                big_operate(true),
                end(reason),
                read(),
                respond_with(Part::Only, true, None, false),
                big_operate(true),
                respond_with(Part::Only, false, None, false),
                Op::Stop(stop),
                respond_with(Part::Only, true, None, false),
                end(reason),
                read(),
                advance(20),
            ]));
        }
    }
}

// catches a harness that still expects a confirm the master stopped sending, or the frame it
// stopped, once the session ends or the association is removed
#[test]
fn confirm_stopped_then_settled() {
    for with in [false, true] {
        for part in [Part::Only, Part::First] {
            for abort in [false, true] {
                for ending in 0..4 {
                    let mut ops = vec![
                        if with { read_with() } else { read() },
                        Op::Stop(0),
                        respond_with(part, true, None, abort),
                    ];
                    match ending {
                        0 => ops.push(end(Reason::Disconnected)),
                        1 => ops.push(end(Reason::Dropped)),
                        2 => {
                            ops.push(remove());
                            ops.push(add());
                        }
                        _ => {}
                    }
                    ops.extend([
                        respond_with(Part::Last, true, None, false),
                        read(),
                        respond_with(Part::Only, true, None, false),
                        advance(20),
                    ]);
                    run(&case(ops));
                }
            }
        }
    }
}

// catches a harness that still expects a confirm, or a task, of an association that was removed
// and added again
#[test]
fn unanswered_window() {
    for interrupt in [None, Some(0), Some(1), Some(2)] {
        let mut ops = vec![read()];
        ops.extend(interrupt.map(Op::Interrupt));
        ops.extend([
            respond_with(Part::First, true, None, false),
            remove(),
            add(),
            respond_with(Part::Last, true, None, false),
            read(),
            respond_with(Part::Only, true, None, false),
            unsolicited(false, 0x81),
            respond_with(Part::Only, true, Some(1), false),
            advance(20),
            respond_with(Part::Only, true, None, false),
        ]);
        run(&case(ops));
    }
}

// catches a harness that takes an unsolicited response for a duplicate of one delivered before
// the session ended or the association was added again, or that expects the confirm of one
// across either
#[test]
fn unsolicited_duplicates_across_sessions_and_associations() {
    for stop in [None, Some(0)] {
        for middle in 0..4 {
            let mut ops = vec![unsolicited(false, 0x81), unsolicited(true, 0x81)];
            ops.extend(stop.map(Op::Stop));
            ops.push(unsolicited(true, 0x01));
            match middle {
                0 => ops.push(end(Reason::Disconnected)),
                1 => {
                    ops.push(remove());
                    ops.push(add());
                }
                2 => ops.push(end(Reason::Dropped)),
                _ => {}
            }
            ops.extend([
                unsolicited(true, 0x01),
                unsolicited(true, 0x01),
                unsolicited(true, 0x81),
                unsolicited(false, 0x81),
                read(),
                unsolicited(true, 0x81),
                respond_with(Part::Only, true, None, false),
            ]);
            run(&case(ops));
        }
    }
}

// catches a harness that checks what the master owes before it waits, when its run is
// interrupted
#[test]
fn interrupted_inputs() {
    for interrupt in 0..6 {
        for stop in [None, Some(0), Some(1)] {
            let mut ops = vec![
                Op::Interrupt(interrupt),
                read(),
                Op::Interrupt(interrupt),
                respond_with(Part::Only, true, None, false),
                Op::Interrupt(interrupt),
                link(LinkControl::RequestLinkStatus),
                Op::Interrupt(interrupt),
                unsolicited(false, 0x81),
                Op::Interrupt(interrupt),
            ];
            ops.extend(stop.map(Op::Stop));
            ops.extend([
                link(LinkControl::ResetLinkStates),
                link(LinkControl::TestLinkStates { fcb: true }),
                Op::Interrupt(interrupt),
                user(UserRequest::LinkStatus),
                Op::Interrupt(interrupt),
                unsolicited(false, 0x01),
                link(LinkControl::LinkStatus),
                remove(),
                link(LinkControl::TestLinkStates { fcb: false }),
                end(Reason::Disabled),
                link(LinkControl::TestLinkStates { fcb: false }),
                advance(20),
            ]);
            run(&case(ops));
        }
    }
}

// catches a harness that forgets a SELECT or OPERATE the master stopped sending, or keeps the
// fragment it began, when the session ends or the association is removed
#[test]
fn operate_stopped() {
    for stop in 0..5 {
        for ending in 0..4 {
            let mut ops = vec![
                big_operate(true),
                Op::Stop(stop),
                respond_with(Part::Only, true, None, false),
            ];
            match ending {
                0 => ops.push(end(Reason::Disconnected)),
                1 => ops.push(end(Reason::Dropped)),
                2 => {
                    ops.push(remove());
                    ops.push(add());
                }
                _ => {}
            }
            ops.extend([
                respond_with(Part::Only, true, None, false),
                big_operate(true),
                respond_with(Part::Only, false, None, false),
                respond_with(Part::Only, false, None, false),
                read(),
                respond_with(Part::Only, true, None, false),
                advance(20),
            ]);
            run(&case(ops));
        }
    }
}

// catches a harness that checks the link replies the master owes before it waits, when it
// stopped a keep-alive
#[test]
fn keep_alive_stopped() {
    for ending in 0..4 {
        let mut config = association();
        config.keep_alive = Some(0);
        let mut ops = vec![Op::Stop(0), advance(2)];
        match ending {
            0 => ops.push(end(Reason::Disconnected)),
            1 => ops.push(end(Reason::Dropped)),
            2 => {
                ops.push(remove());
                ops.push(add());
            }
            _ => {}
        }
        ops.extend([
            link(LinkControl::LinkStatus),
            Op::Stop(0),
            link(LinkControl::RequestLinkStatus),
            remove(),
            advance(3),
            link(LinkControl::RequestLinkStatus),
            Op::Stop(0),
            link(LinkControl::RequestLinkStatus),
            end(Reason::Disconnected),
            advance(3),
        ]);
        let mut case = case(ops);
        case.associations[0] = Some(config);
        run(&case);
    }
}
