// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::time::Duration;

use crate::link::LinkErrorMode;
use crate::master::promise::{Promise, PromiseFamily};
use crate::master::tests::harness::link::{endpoint, MASTER, OUTSTATION};
use crate::master::tests::harness::requests::class_0;
use crate::master::{MasterConfig, TaskError};
use crate::util::test_support::{null, quiet, NullHandler};
use dnp3_core::driver::{EndReason, MonotonicTime, PhysAddr};
use dnp3_core::master::{Master, MasterSetup, UserRequest};

/// The error the core fails a request with when its session ends for `reason`, which the driver
/// must pass on as it is
pub(crate) fn ended_by(reason: EndReason) -> TaskError {
    let mut core = core();
    let mut session = core.begin_session(None);
    let (promise, mut reply) = Promise::one_shot();
    session
        .request(endpoint(OUTSTATION), UserRequest::read(class_0(), promise))
        .unwrap();
    session.end(reason);
    reply.try_recv().unwrap().unwrap_err()
}

/// The error the core has for a request made between sessions, to an association it has
pub(crate) fn refused() -> TaskError {
    core().refusal(endpoint(OUTSTATION))
}

/// A master with one association
fn core() -> Master<NullHandler, PromiseFamily> {
    let config = MasterConfig::new(endpoint(MASTER));
    let now = MonotonicTime::from_elapsed(Duration::ZERO);
    let setup = MasterSetup::new();
    let mut core = Master::stream(&config, setup, LinkErrorMode::Close);
    core.manage()
        .add_association(endpoint(OUTSTATION), PhysAddr::NONE, quiet(), null(), now)
        .unwrap();
    core
}
