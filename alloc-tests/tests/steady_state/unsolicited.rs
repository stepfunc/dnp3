// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use dnp3_alloc_tests::Counts;
use dnp3_core::app::EventClasses;

use crate::fixture::{Cores, Frames, Pair, Setup, Tally, CHANGED_PER_CYCLE, CYCLES};

/// An unsolicited response of the events that database updates made during the cycle, and its
/// confirm.
///
/// Catches an allocation in sending an unsolicited response from the outstation, in processing
/// one at the master and extracting its events, in formatting the confirm, and in clearing the
/// confirmed events.
#[test]
fn unsolicited_response_with_confirm() {
    let mut setup = Setup::new();
    setup.association = setup
        .association
        .disable_unsol_classes(EventClasses::all())
        .enable_unsol_classes(EventClasses::all());
    setup.outstation = setup.outstation.support_unsolicited(true);
    let mut cores = Cores::new(setup);
    let mut pair = cores.begin();

    let (tally, counts) = pair.measure(Pair::change_analog_inputs);

    let events = CYCLES * usize::from(CHANGED_PER_CYCLE);
    assert_eq!(
        tally,
        Tally {
            unsolicited: CYCLES,
            analog_values: events,
            events_cleared: events,
            unsolicited_confirms: CYCLES,
            master_frames: Frames::data(CYCLES),
            outstation_frames: Frames::data(CYCLES),
            ..Tally::default()
        }
    );
    assert_eq!(counts, Counts::default());
}
