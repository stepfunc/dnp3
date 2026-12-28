// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// How a TCP or TLS client logs its failed attempts to connect
///
/// Changes of state are logged the same way in both modes: a new connection at the INFO level, and
/// a lost one at the WARN level. With TLS 1.3, a server that refuses the client's certificate does so
/// after the client's handshake completes, so it shows as a connection that is made and then lost,
/// again and again, in both modes.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum ChannelLoggingMode {
    /// Log each failed attempt at the WARN level, with its cause
    ///
    /// This is the default. It repeats for as long as the endpoint can't be reached, as often as the
    /// client tries.
    #[default]
    Verbose,
    /// Log each failed attempt at the DEBUG level
    ///
    /// This keeps a long outage out of the log, but the reason that an endpoint can't be reached,
    /// such as a wrong host name or a bad certificate, is then logged only at the DEBUG level. The
    /// client's listener is told that an attempt failed, but not why.
    StateChanges,
}
