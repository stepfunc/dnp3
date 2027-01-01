// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// The role of a link-layer endpoint, which sets the direction bit it sends and the frames it
/// accepts
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct LinkRole {
    /// a master sets the DIR bit of the frames it sends and ignores broadcasts, and an outstation
    /// clears it and accepts them
    pub(crate) is_master: bool,
}

#[cfg(feature = "master")]
impl LinkRole {
    pub(crate) const MASTER: Self = Self { is_master: true };
}

#[cfg(feature = "outstation")]
impl LinkRole {
    pub(crate) const OUTSTATION: Self = Self { is_master: false };
}
