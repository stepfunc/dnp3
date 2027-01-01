// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// The role of a link-layer endpoint, which sets the direction bit it sends and the frames it
/// accepts
///
/// Each role is a constant that its own module defines: `LinkRole::MASTER` and
/// `LinkRole::OUTSTATION`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct LinkRole {
    /// the DIR bit of the frames it sends
    pub(crate) dir_bit: bool,
    /// whether it accepts frames sent to a broadcast address
    pub(crate) accepts_broadcast: bool,
}
