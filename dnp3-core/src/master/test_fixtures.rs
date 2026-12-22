// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Applications and associations shared by the master's tests

use alloc::rc::Rc;
use core::cell::Cell;
use core::time::Duration;

use crate::app::{EventClasses, Timestamp};
use crate::driver::PhysAddr;
use crate::link::EndpointAddress;
use crate::master::association::{Association, AssociationConfig};
use crate::master::completion::{Complete, Completions};
use crate::master::error::TaskError;
use crate::master::{Classes, MasterApplication, NoReader, ReadHandler};
use crate::transport::FragmentAddr;
use crate::util::clock::MonotonicTime;

/// An application that ignores every callback
pub(crate) struct NullHandler;

impl ReadHandler for NullHandler {}

impl MasterApplication for NullHandler {
    type RequestReader = NoReader;
    type FileReader = NoReader;
}

pub(crate) fn null() -> NullHandler {
    NullHandler
}

/// A fixed system time, which tests can report instead of the clock's
pub(crate) const SYSTEM_TIME: Timestamp = Timestamp::new(1_700_000_000_000);

/// A g50 header of `variation` with a one-byte count of one, then `time`: its 48 bits, least
/// significant byte first
pub(crate) fn g50_count_of_one(variation: u8, time: u64) -> Vec<u8> {
    let mut objects = vec![50, variation, 0x07, 1];
    objects.extend_from_slice(&time.to_le_bytes()[..6]);
    objects
}

impl AssociationConfig {
    /// A configuration with no startup integrity poll, no unsolicited setup and no automatic
    /// scans, so tests see only the requests they make
    pub(crate) fn quiet() -> Self {
        Self::default()
            .disable_unsol_classes(EventClasses::none())
            .enable_unsol_classes(EventClasses::none())
            .startup_integrity_classes(Classes::none())
            .keep_alive(None)
            .auto_integrity_scan_on_buffer_overflow(false)
    }
}

/// The address of the outstation at `link`, with no physical address
pub(crate) fn fragment_addr(link: EndpointAddress) -> FragmentAddr {
    FragmentAddr {
        link,
        phys: PhysAddr::NONE,
    }
}

/// An association with the outstation at `link`, whose application is `app`, whose timers start
/// at its clock's epoch
pub(crate) fn association<A: MasterApplication, S: Completions>(
    link: EndpointAddress,
    config: AssociationConfig,
    app: A,
) -> Association<A, S> {
    Association::new(
        fragment_addr(link),
        config,
        app,
        MonotonicTime::from_elapsed(Duration::ZERO),
    )
}

/// Completions for tests that run the master without Tokio: each result goes to a closure the
/// test chose
pub(crate) struct TestCompletions;

impl Completions for TestCompletions {
    type Sink<T: 'static> = TestSink<T>;
    type ReadSink<R> = TestSink<Result<Box<R>, TaskError>>;
}

/// A closure that receives a result
pub(crate) struct TestSink<T>(Box<dyn FnOnce(T)>);

impl<T> Complete<T> for TestSink<T> {
    fn complete(self, value: T) {
        (self.0)(value)
    }
}

impl<T: 'static> TestSink<T> {
    pub(crate) fn new<F: FnOnce(T) + 'static>(f: F) -> Self {
        Self(Box::new(f))
    }

    /// A sink that drops the result, for a test that ignores it
    pub(crate) fn discard() -> Self {
        Self::new(drop)
    }

    /// A sink that keeps the result in the slot returned with it
    pub(crate) fn kept() -> (Self, Slot<T>) {
        let slot = Rc::new(Cell::new(None));
        let kept = Rc::clone(&slot);
        (Self::new(move |value| kept.set(Some(value))), Slot(slot))
    }
}

/// A sink that sends its result to the receiver returned with it, which reports
/// [`TryRecvError::Empty`](std::sync::mpsc::TryRecvError::Empty) until the sink is completed, and
/// [`TryRecvError::Disconnected`](std::sync::mpsc::TryRecvError::Disconnected) once it's dropped
/// without being completed
pub(crate) fn test_result<T: 'static>() -> (TestSink<T>, std::sync::mpsc::Receiver<T>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let sink = TestSink::new(move |value| {
        // the test may have dropped the receiver
        drop(tx.send(value));
    });
    (sink, rx)
}

/// Where a [`TestSink::kept`] sink keeps its result
pub(crate) struct Slot<T>(Rc<Cell<Option<T>>>);

impl<T> Slot<T> {
    /// The result, if the sink was completed and it wasn't taken yet
    pub(crate) fn take(&self) -> Option<T> {
        self.0.take()
    }
}
