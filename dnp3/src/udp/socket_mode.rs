// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// Which remote endpoints a UDP outstation exchanges datagrams with
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UdpSocketMode {
    /// Read and write datagrams only from and to the configured remote endpoint, matching both
    /// its address and its port
    OneToOne,
    /// Accept datagrams from any source address and port
    ///
    /// The outstation answers each request at the address and port it came from, and uses the
    /// configured remote endpoint only for unsolicited responses. A master that sends from a
    /// different port than the one configured needs this mode. It also lets anyone who can send
    /// datagrams to the outstation direct its responses to an address of their choosing.
    OneToMany,
}
