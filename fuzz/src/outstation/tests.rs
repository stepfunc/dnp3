// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::case::{
    Answer, ApplicationCase, ApplicationIinCase, BufferCase, Case, ChannelCase, Op, PointsCase,
    VariationsCase, MASTER, STATIONS,
};
use super::harness::run;
use crate::wire::{encode_frame, DIR, PRM};

/// The control field of REQUEST_LINK_STATUS from a master
const REQUEST_LINK_STATUS: u8 = DIR | PRM | 0x09;

/// A channel read `read_chunk` bytes at a time, which runs `ops`
fn case(read_chunk: u8, ops: Vec<Op>) -> Case {
    let variations = VariationsCase {
        first_static: 0,
        first_event: 0,
        stride: 0,
    };
    Case {
        channel: ChannelCase {
            unsolicited: false,
            hold: None,
            broadcast: false,
            any_master: false,
            self_address: false,
            solicited_buffer: BufferCase::Default,
            unsolicited_buffer: BufferCase::Default,
            rx_buffer: BufferCase::Default,
            contiguous: true,
            online: true,
            points: PointsCase {
                binary: variations,
                double_bit: variations,
                binary_output: variations,
                counter: variations,
                frozen_counter: variations,
                analog: variations,
                analog_output: variations,
                counter_dead_band: 0,
                frozen_counter_dead_band: 0,
                analog_dead_band: 0.0,
                analog_output_dead_band: 0.0,
            },
            max_events: [10; 3],
            class_zero_toggled: 0,
            extra_read_selection: 0,
            max_controls: None,
            max_non_read_headers: None,
            max_unsolicited_retries: None,
            unsolicited_retry_delay: 0,
            confirm_timeout: 0,
            select_timeout: 0,
            read_chunk,
            close_on_error: false,
        },
        application: ApplicationCase {
            controls_succeed: true,
            result: Answer::Success,
            restarts: false,
            write_dead_bands: false,
            assign_class: false,
            accept_attr_writes: false,
            iin: ApplicationIinCase {
                need_time: false,
                local_control: false,
                device_trouble: false,
                config_corrupt: false,
            },
            defaults: [false; 2],
        },
        ops,
    }
}

/// Many frames that each call for a link reply, read a byte at a time in one run, need more polls
/// than their bytes: the budget must count the replies too, or a run that only waits on its input
/// fails as one that never waits
#[test]
fn a_run_of_many_frames_owing_replies_read_a_byte_at_a_time_waits_within_its_budget() {
    let mut bytes = Vec::new();
    for _ in 0..100 {
        encode_frame(REQUEST_LINK_STATUS, STATIONS[0], MASTER, &[], &mut bytes);
    }
    for read_chunk in [0, 1] {
        run(&case(read_chunk, vec![Op::Bytes(bytes.clone())]));
    }
}
