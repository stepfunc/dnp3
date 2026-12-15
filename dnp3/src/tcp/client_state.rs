// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// State of a TCP or TLS client connection
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ClientState {
    /// Disabled
    Disabled,
    /// Attempting to connect
    Connecting,
    /// Connected
    Connected,
    /// Waiting to retry after a failed attempt to connect
    WaitAfterFailedConnect(std::time::Duration),
    /// Waiting to reconnect after a disconnection
    WaitAfterDisconnect(std::time::Duration),
    /// Shut down
    Shutdown,
}
