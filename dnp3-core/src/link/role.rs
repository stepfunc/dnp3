// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// The role of a link-layer endpoint, which sets the direction bit it sends and the frames it
/// accepts
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct LinkRole {
    /// the DIR bit of the frames it sends
    pub(crate) dir_bit: bool,
    /// whether it accepts frames sent to a broadcast address
    pub(crate) accepts_broadcast: bool,
}

#[cfg(feature = "master")]
impl LinkRole {
    /// A master sets the DIR bit, and nothing broadcasts to it
    pub(crate) const MASTER: Self = Self {
        dir_bit: true,
        accepts_broadcast: false,
    };
}

#[cfg(feature = "outstation")]
impl LinkRole {
    /// An outstation leaves the DIR bit clear, and a master may broadcast to it
    pub(crate) const OUTSTATION: Self = Self {
        dir_bit: false,
        accepts_broadcast: true,
    };
}
