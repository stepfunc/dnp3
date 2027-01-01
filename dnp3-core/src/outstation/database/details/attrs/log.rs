// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::AttrTooLong;
use crate::outstation::read_log::Tracing;

pub(crate) fn log_selection_full(max: usize, refused: usize) {
    warn!("READ exceeds the maximum of {max} attribute selections per request: {refused} refused");
}

/// Receives what writing an attribute reports, which the no-panic check replaces
pub(crate) trait AttrLog {
    /// An attribute that can't be encoded, which the response skips
    fn attr_not_encodable(err: AttrTooLong);
}

impl AttrLog for Tracing {
    fn attr_not_encodable(err: AttrTooLong) {
        error!("Unable to write attribute: {}", err);
    }
}
