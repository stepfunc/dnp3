// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::EventClasses;
use crate::outstation::database::read::IinObjects;

pub(crate) struct ResponseInfo {
    /// true if the written response contains events
    pub(crate) has_events: bool,
    /// true if all selected data has been written (FIN == 1)
    pub(crate) complete: bool,
    /// the g80v1 objects the fragment carries, if any, to fill from its header's IIN
    pub(crate) iin: Option<IinObjects>,
}

pub(crate) struct EventsInfo {
    /// which classes have unwritten events
    pub(crate) unwritten_classes: EventClasses,
    /// True if an overflow occurred
    pub(crate) is_overflown: bool,
}

impl ResponseInfo {
    pub(crate) fn need_confirm(&self) -> bool {
        self.has_events || !self.complete
    }
}
