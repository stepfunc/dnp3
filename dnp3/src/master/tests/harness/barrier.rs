// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::master::{MasterApplication, MasterChannel};

/// Every message sent to `master` before this returns has been processed by the master task
pub(crate) async fn barrier<A: MasterApplication>(master: &mut MasterChannel<A>) {
    master.get_decode_level().await.unwrap();
}
