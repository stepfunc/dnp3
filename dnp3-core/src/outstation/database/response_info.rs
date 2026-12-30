// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{EventClasses, Iin, Iin1, Iin2};

pub(crate) struct ResponseInfo {
    /// true if the written response contains events
    pub(crate) has_events: bool,
    /// true if all selected data has been written (FIN == 1)
    pub(crate) complete: bool,
}

pub(crate) struct EventsInfo {
    /// which classes have unwritten events
    pub(crate) unwritten_classes: EventClasses,
    /// True if an overflow occurred
    pub(crate) is_overflown: bool,
}

impl EventsInfo {
    /// The bits that report the events: those of the classes with unwritten events, and the
    /// overflow
    pub(crate) fn iin(&self) -> Iin {
        let mut iin = Iin::default();
        if self.unwritten_classes.class1 {
            iin |= Iin1::CLASS_1_EVENTS;
        }
        if self.unwritten_classes.class2 {
            iin |= Iin1::CLASS_2_EVENTS;
        }
        if self.unwritten_classes.class3 {
            iin |= Iin1::CLASS_3_EVENTS;
        }
        if self.is_overflown {
            iin |= Iin2::EVENT_BUFFER_OVERFLOW;
        }
        iin
    }
}

impl ResponseInfo {
    pub(crate) fn need_confirm(&self) -> bool {
        self.has_events || !self.complete
    }
}
