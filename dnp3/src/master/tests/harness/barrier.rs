// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::Period;
use crate::master::tests::harness::link::endpoint;
use crate::master::{
    AssociationHandle, MasterApplication, MasterChannel, PollErrorKind, ReadRequest,
};

/// An address the tests give no association
pub(crate) const NOBODY: u16 = 0xFFEF;

/// Make a call that waits for the task of `master` to answer, whether it has a session or not, and
/// changes nothing: it adds a poll to an association the master doesn't have. The answer is
/// `NoSuchAssociation`, or `Shutdown` if the task can't give one
pub(crate) async fn call_task<A: MasterApplication>(master: &MasterChannel<A>) -> PollErrorKind {
    let nobody = AssociationHandle::new(endpoint(NOBODY), master.inner().clone());
    let added = nobody
        .add_poll(ReadRequest::new(), Period::from_secs(1))
        .await;
    added.unwrap_err().kind()
}

/// Every message sent to `master` before this returns has been processed by the master task
pub(crate) async fn barrier<A: MasterApplication>(master: &mut MasterChannel<A>) {
    assert_eq!(call_task(master).await, PollErrorKind::NoSuchAssociation);
}
