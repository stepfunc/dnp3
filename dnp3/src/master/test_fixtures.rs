// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Applications and associations shared by the master's tests

use std::time::Duration;

use crate::app::Timestamp;
use crate::link::EndpointAddress;
use crate::master::association::{Association, AssociationConfig};
use crate::master::{MasterApplication, NoReader, ReadHandler};
use crate::phys::PhysAddr;
use crate::transport::FragmentAddr;
use crate::util::clock::{MonotonicTime, Now};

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

/// The address of the outstation at `link`, with no physical address
pub(crate) fn fragment_addr(link: EndpointAddress) -> FragmentAddr {
    FragmentAddr {
        link,
        phys: PhysAddr::NONE,
    }
}

/// An association with the outstation at `link`, whose application is `app`, created at its
/// clock's epoch
pub(crate) fn association<A: MasterApplication>(
    link: EndpointAddress,
    config: AssociationConfig,
    app: A,
) -> Association<A> {
    let epoch = Now {
        monotonic: MonotonicTime::from_elapsed(Duration::ZERO),
        wall: None,
    };
    Association::new(fragment_addr(link), config, app, epoch)
}
