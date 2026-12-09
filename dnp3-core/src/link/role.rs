// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// The role of a link-layer endpoint, which sets the direction bit it sends and the frames it accepts
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum LinkRole {
    Master,
    /// an outstation, which also accepts frames sent to the self address when `self_address` is enabled
    Outstation {
        self_address: bool,
    },
}

impl LinkRole {
    /// the DIR bit of frames sent by this endpoint
    pub(crate) fn dir_bit(self) -> bool {
        matches!(self, Self::Master)
    }
}
