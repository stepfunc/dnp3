// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Benchmarks of a master and an outstation of `dnp3-core` exchanging data in memory
//!
//! Each benchmark runs both cores on one thread through the public sans-I/O API, as an I/O loop
//! would, over an in-memory link and with a clock that stands still while it measures. An
//! iteration is one complete exchange, from the master queuing a READ until neither side has
//! anything left to do: the request, every fragment of the response and the confirms it asks for.
//! So the time covers formatting and parsing at the link, transport and application layers, both
//! cores' scheduling, the database's work and the master's read handler, plus the copies between
//! the in-memory link and the cores, but no I/O and no async runtime. What sets an exchange up,
//! such as the updates that make events, is outside the timed part.
//!
//! - `integrity_poll`: a class 1, 2, 3 and 0 READ of an outstation with [`POINTS`] each of binary
//!   inputs, analog inputs and counters, in their default static variations (g1v1, g30v1, g20v1)
//!   and with no events, so the response is the static values, over several fragments.
//! - `integrity_poll_float`: the same, with the analog inputs read as single-precision floats
//!   (g30v5).
//! - `event_poll`: a class 1, 2 and 3 READ after [`EVENTS`] analog inputs each made an event
//!   (g32v1), until the outstation receives the confirms and clears them.
//!
//! Each reports elements per second, an element being a value the master receives. Before a
//! benchmark measures, it makes one exchange and checks that the read succeeded, that the master
//! received every value, in the variations the benchmark names, and that the outstation cleared
//! every event. After each measured exchange, outside the timed part, it checks that the exchange
//! delivered the same: so a failed exchange can't be measured as a fast one.

use std::time::{Duration, Instant};

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use dnp3_core::app::measurement::{AnalogInput, BinaryInput, Counter, Flags, Time};
use dnp3_core::app::Variation;
use dnp3_core::master::{Classes, ReadRequest};
use dnp3_core::outstation::database::{
    Add, AnalogInputConfig, BinaryInputConfig, CounterConfig, Database, DatabaseConfig,
    EventBufferConfig, EventClass, EventMode, StaticAnalogInputVariation, Update, UpdateOptions,
};

use crate::fixture::{Cores, Outcome, Pair};

mod fixture;

/// The points of each type in the outstation's database, from index 0
const POINTS: u16 = 1000;

/// The analog inputs that make an event before each event poll, from index 0
const EVENTS: u16 = 500;

criterion_group! {
    name = benches;
    config = Criterion::default().without_plots();
    targets = integrity_poll, integrity_poll_float, event_poll
}
criterion_main!(benches);

fn integrity_poll(c: &mut Criterion) {
    bench(
        c,
        "integrity_poll",
        database(AnalogInputConfig::default()),
        ReadRequest::new().add_classes(Classes::all()),
        |_| {},
        Expected {
            values: 3 * POINTS,
            events_cleared: 0,
            variations: &[
                Variation::Group1Var1,
                Variation::Group30Var1,
                Variation::Group20Var1,
            ],
        },
    );
}

fn integrity_poll_float(c: &mut Criterion) {
    bench(
        c,
        "integrity_poll_float",
        database(AnalogInputConfig::default().s_var(StaticAnalogInputVariation::Group30Var5)),
        ReadRequest::new().add_classes(Classes::all()),
        |_| {},
        Expected {
            values: 3 * POINTS,
            events_cleared: 0,
            variations: &[
                Variation::Group1Var1,
                Variation::Group30Var5,
                Variation::Group20Var1,
            ],
        },
    );
}

fn event_poll(c: &mut Criterion) {
    bench(
        c,
        "event_poll",
        database(AnalogInputConfig::default()),
        ReadRequest::new().add_classes(Classes::class123()),
        |pair| pair.update_database(make_events),
        Expected {
            values: EVENTS,
            events_cleared: EVENTS,
            variations: &[Variation::Group32Var1],
        },
    );
}

/// What every exchange of a benchmark delivers
struct Expected {
    /// values the master receives, which are the elements the benchmark reports
    values: u16,
    /// events the outstation clears
    events_cleared: u16,
    /// the variations of the headers the master receives, in any order
    variations: &'static [Variation],
}

/// Benchmark the exchange in which the master reads `request` from an outstation with `database`,
/// after `prepare` sets it up, as the group `name`. Every exchange delivers what's `expected`
fn bench<P: FnMut(&mut Pair)>(
    c: &mut Criterion,
    name: &str,
    database: Database,
    request: ReadRequest,
    mut prepare: P,
    expected: Expected,
) {
    let mut cores = Cores::new(database);
    let mut pair = cores.begin();

    prepare(&mut pair);
    let (first, variations) = pair.first_exchange(request.clone());
    assert_eq!(
        first,
        Outcome {
            read: Some(Ok(())),
            values: usize::from(expected.values),
            events_cleared: usize::from(expected.events_cleared),
            ..first
        }
    );
    let missing: Vec<Variation> = (expected.variations.iter())
        .filter(|variation| !variations.contains(variation))
        .copied()
        .collect();
    let unexpected: Vec<Variation> = (variations.iter())
        .filter(|variation| !expected.variations.contains(variation))
        .copied()
        .collect();
    assert_eq!((missing, unexpected), (Vec::new(), Vec::new()));

    let mut group = c.benchmark_group(name);
    group.throughput(Throughput::Elements(u64::from(expected.values)));
    group.bench_function("exchange", |b| {
        b.iter_custom(|iterations| {
            let mut measured = Duration::ZERO;
            for _ in 0..iterations {
                prepare(&mut pair);
                let request = request.clone();
                let start = Instant::now();
                let outcome = pair.exchange(request);
                measured += start.elapsed();
                assert_eq!(outcome, first);
            }
            measured
        });
    });
    group.finish();
}

/// A database of [`POINTS`] binary inputs, analog inputs configured with `analog` and counters,
/// all in class 1, each with a value that depends on its index
fn database(analog: AnalogInputConfig) -> Database {
    let config = DatabaseConfig::new(EventBufferConfig::no_events().max_class_1(EVENTS));
    let mut database = Database::new(config);
    let class = Some(EventClass::Class1);
    let time = Time::synchronized(0);
    for index in 0..POINTS {
        assert!(database.add(index, class, BinaryInputConfig::default()));
        assert!(database.add(index, class, analog));
        assert!(database.add(index, class, CounterConfig::default()));
        let binary = BinaryInput::new(index % 2 == 0, Flags::ONLINE, time);
        let analog = AnalogInput::new(f64::from(index) * 1.5, Flags::ONLINE, time);
        let counter = Counter::new(u32::from(index) * 3, Flags::ONLINE, time);
        database.update(index, &binary, UpdateOptions::no_event());
        database.update(index, &analog, UpdateOptions::no_event());
        database.update(index, &counter, UpdateOptions::no_event());
    }
    database
}

/// Make an event of each of the first [`EVENTS`] analog inputs. Each gets the same value every
/// time, so every exchange delivers the same events, and the event is forced, since the value
/// doesn't change
fn make_events(database: &mut Database) {
    let options = UpdateOptions::new(true, EventMode::Force);
    for index in 0..EVENTS {
        let value = AnalogInput::new(-f64::from(index), Flags::ONLINE, Time::synchronized(0));
        database.update(index, &value, options);
    }
}
