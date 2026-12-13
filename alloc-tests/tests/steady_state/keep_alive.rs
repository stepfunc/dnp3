// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use dnp3_alloc_tests::Counts;
use dnp3_core::app::Period;

use crate::fixture::{Cores, Frames, Setup, Tally, CYCLE, CYCLES};

/// The master's keep-alive: a REQUEST_LINK_STATUS after a cycle with nothing received, and the
/// outstation's LINK_STATUS reply.
///
/// Catches an allocation in constructing the master's link status request, in the outstation's
/// link-layer reply, and in the master processing it.
#[test]
fn master_keep_alive_and_reply() {
    let mut setup = Setup::new();
    setup.association = setup
        .association
        .keep_alive(Some(Period::saturating(CYCLE)));
    let mut cores = Cores::new(setup);
    let mut pair = cores.begin();

    let (tally, counts) = pair.measure(|_| {});

    assert_eq!(
        tally,
        Tally {
            master_frames: Frames {
                link_status_requests: CYCLES,
                ..Frames::default()
            },
            outstation_frames: Frames {
                link_status_replies: CYCLES,
                ..Frames::default()
            },
            ..Tally::default()
        }
    );
    assert_eq!(counts, Counts::default());
}

/// The outstation's keep-alive: a REQUEST_LINK_STATUS after a cycle with nothing from the master,
/// and the master's LINK_STATUS reply.
///
/// Catches an allocation in constructing the outstation's link status request, in the master's
/// link-layer reply, and in the outstation processing it.
#[test]
fn outstation_keep_alive_and_reply() {
    let mut setup = Setup::new();
    setup.channel = setup.channel.keep_alive(Some(Period::saturating(CYCLE)));
    let mut cores = Cores::new(setup);
    let mut pair = cores.begin();

    let (tally, counts) = pair.measure(|_| {});

    assert_eq!(
        tally,
        Tally {
            master_frames: Frames {
                link_status_replies: CYCLES,
                ..Frames::default()
            },
            outstation_frames: Frames {
                link_status_requests: CYCLES,
                ..Frames::default()
            },
            ..Tally::default()
        }
    );
    assert_eq!(counts, Counts::default());
}
