// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use dnp3_alloc_tests::Counts;
use dnp3_core::app::Variation;
use dnp3_core::master::{Classes, ReadRequest};

use crate::fixture::{Cores, Frames, Pair, Setup, Tally, ANALOG_INPUTS, CHANGED_PER_CYCLE, CYCLES};

/// An integrity poll of class 1, 2 and 3 events and class 0, whose response of 128 analog inputs
/// spans three link frames.
///
/// Catches an allocation in formatting a poll's request, such as copying the headers of a poll
/// with several of them for each run, and in assembling a response of several segments and
/// extracting its static values.
#[test]
fn integrity_poll_over_several_frames() {
    // two calls, so the request holds four headers, which a poll shares between its runs. A single
    // call with every class is kept inline
    let mut setup = Setup::new();
    setup.poll = Some(
        ReadRequest::new()
            .add_classes(Classes::class123())
            .add_classes(Classes::class0()),
    );
    let mut cores = Cores::new(setup);
    let mut pair = cores.begin();

    let (tally, counts) = pair.measure(|_| {});

    assert_eq!(
        tally,
        Tally {
            polls: CYCLES,
            analog_values: CYCLES * usize::from(ANALOG_INPUTS),
            master_frames: Frames::data(CYCLES),
            // 128 g30v1 values of 5 bytes take three segments
            outstation_frames: Frames::data(3 * CYCLES),
            ..Tally::default()
        }
    );
    assert_eq!(counts, Counts::default());
}

/// An event poll with a header for each event class, of the events that database updates made
/// during the cycle, and the confirm that clears them.
///
/// Catches an allocation in updating the database and buffering its events, in formatting a poll
/// with several headers, in writing the events into a response, in extracting them, in
/// formatting the confirm, and in clearing the confirmed events.
#[test]
fn event_poll_with_confirm() {
    let mut setup = Setup::new();
    setup.poll = Some(event_poll());
    let mut cores = Cores::new(setup);
    let mut pair = cores.begin();

    let (tally, counts) = pair.measure(Pair::change_analog_inputs);

    let events = CYCLES * usize::from(CHANGED_PER_CYCLE);
    assert_eq!(
        tally,
        Tally {
            polls: CYCLES,
            analog_values: events,
            events_cleared: events,
            // the READ and the confirm
            master_frames: Frames::data(2 * CYCLES),
            outstation_frames: Frames::data(CYCLES),
            ..Tally::default()
        }
    );
    assert_eq!(counts, Counts::default());
}

/// A poll of class 1, 2 and 3 events, with a header for each class
pub(crate) fn event_poll() -> ReadRequest {
    ReadRequest::new()
        .add_all_objects(Variation::Group60Var2)
        .add_all_objects(Variation::Group60Var3)
        .add_all_objects(Variation::Group60Var4)
}
