// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use arbitrary::{Arbitrary, Unstructured};

use super::case::{Case, Op, MASTER, STATIONS};
use super::harness::run;
use crate::wire::{encode_frame, DIR, PRM};

/// The control field of REQUEST_LINK_STATUS from a master
const REQUEST_LINK_STATUS: u8 = DIR | PRM | 0x09;

/// Many frames that each call for a link reply, read a byte at a time in one run, need more polls
/// than their bytes: the budget must count the replies too, or a run that only waits on its input
/// fails as one that never waits
#[test]
fn a_run_of_many_frames_owing_replies_read_a_byte_at_a_time_waits_within_its_budget() {
    let mut bytes = Vec::new();
    for _ in 0..100 {
        encode_frame(REQUEST_LINK_STATUS, STATIONS[0], MASTER, &[], &mut bytes);
    }
    // the case of no input: every choice its first, every number 0
    let mut case = Case::arbitrary(&mut Unstructured::new(&[])).expect("a case");
    case.channel.read_chunk = 1;
    case.ops = vec![Op::Bytes(bytes)];
    run(&case);
}
