// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::Period;
use crate::tcp::{ConnectionInfo, EndpointList};

/// [`EndpointList::connect_timeout`], where `None` restores the OS's limit
pub fn set_connect_timeout(list: EndpointList, connect_timeout: Option<Period>) -> EndpointList {
    EndpointList {
        connect_timeout,
        ..list
    }
}

/// [`ConnectionInfo::timeout`], where `None` restores the OS's limit
pub fn set_connection_timeout(info: ConnectionInfo, timeout: Option<Period>) -> ConnectionInfo {
    ConnectionInfo { timeout, ..info }
}
