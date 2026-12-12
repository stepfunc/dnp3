// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// Which remote endpoints a UDP outstation exchanges datagrams with
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UdpSocketMode {
    /// Read from and answer only the remote endpoint, matching its address and port
    ///
    /// Bind the local address the master sends to, not a wildcard address: the socket then
    /// receives only on the local address that the route to the master uses.
    OneToOne,
    /// Accept requests from any UDP endpoint and reply to the source address and port of each
    /// accepted request
    ///
    /// Unsolicited responses and link status requests go to the remote endpoint. A master whose
    /// source address or port can vary needs this mode: one that sends from another port, through
    /// NAT, or as one of a redundant pair.
    OneToMany,
}
