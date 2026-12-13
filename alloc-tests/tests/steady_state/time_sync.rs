// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use dnp3_alloc_tests::Counts;
use dnp3_core::master::TimeSyncProcedure;

use crate::fixture::{Cores, Frames, Pair, Setup, Tally, CYCLES};
use crate::polls::event_poll;

/// The automatic LAN time synchronization, which the outstation asks for in its response to each
/// run of a poll: RECORD_CURRENT_TIME, then a WRITE of the last recorded time.
///
/// Catches an allocation in starting the automatic task from the IIN bit, in formatting either
/// request, and in handling the write of the time at the outstation.
#[test]
fn automatic_lan_time_sync() {
    let (tally, counts) = time_sync_cycles(TimeSyncProcedure::Lan);

    assert_eq!(
        tally,
        Tally {
            record_current_time_starts: CYCLES,
            ..time_sync_tally()
        }
    );
    assert_eq!(counts, Counts::default());
}

/// The automatic non-LAN time synchronization, which the outstation asks for in its response to
/// each run of a poll: DELAY_MEASURE, then a WRITE of the absolute time.
///
/// Catches an allocation in starting the automatic task from the IIN bit, in formatting either
/// request, in answering the delay measurement, and in handling the write of the time at the
/// outstation.
#[test]
fn automatic_non_lan_time_sync() {
    let (tally, counts) = time_sync_cycles(TimeSyncProcedure::NonLan);

    assert_eq!(
        tally,
        Tally {
            delay_measure_starts: CYCLES,
            ..time_sync_tally()
        }
    );
    assert_eq!(counts, Counts::default());
}

/// Measure cycles in which the outstation asks for the time and the master writes it with
/// `procedure`
fn time_sync_cycles(procedure: TimeSyncProcedure) -> (Tally, Counts) {
    let mut setup = Setup::new();
    setup.association = setup.association.auto_time_sync(Some(procedure));
    setup.poll = Some(event_poll());
    let mut cores = Cores::new(setup);
    let mut pair = cores.begin();
    pair.measure(Pair::need_time)
}

/// What either procedure does over the measured cycles, but for its first request: a run of the
/// poll, whose response asks for the time, then the two requests of the synchronization, and a
/// response to each
fn time_sync_tally() -> Tally {
    Tally {
        polls: CYCLES,
        time_syncs: CYCLES,
        time_writes: CYCLES,
        master_frames: Frames::data(3 * CYCLES),
        outstation_frames: Frames::data(3 * CYCLES),
        ..Tally::default()
    }
}
