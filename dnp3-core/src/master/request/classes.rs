// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::format::write::HeaderWriter;
use crate::app::variations::*;
use crate::app::EventClasses;

use super::read::ReadHeader;

/// struct recording which event classes and class 0 are enabled
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Classes {
    /// enable class zero
    pub class0: bool,
    /// enabled event classes
    pub events: EventClasses,
}

impl EventClasses {
    pub(crate) fn write(self, writer: &mut HeaderWriter) -> Result<(), scursor::WriteError> {
        Classes::new(false, self).write(writer)
    }
}

impl Classes {
    /// construct a `Classes` from its fields
    pub const fn new(class0: bool, events: EventClasses) -> Self {
        Self { class0, events }
    }

    /// construct a `Classes` with everything enabled
    pub const fn all() -> Self {
        Self::new(true, EventClasses::all())
    }

    /// construct a `Classes` with all events, without class 0.
    pub fn class123() -> Self {
        Self::new(false, EventClasses::all())
    }

    /// construct a `Classes` with class 0 and no events
    pub fn class0() -> Self {
        Self::new(true, EventClasses::none())
    }

    /// construct a `Classes` with nothing enabled
    pub fn none() -> Self {
        Self::new(false, EventClasses::none())
    }

    /// test if any classes (0/1/2/3) are enabled
    pub(crate) fn any(&self) -> bool {
        self.class0 || self.events.any()
    }

    pub(crate) fn write(self, writer: &mut HeaderWriter) -> Result<(), scursor::WriteError> {
        for variation in self.variations() {
            writer.write_all_objects_header(variation)?;
        }
        Ok(())
    }

    /// the class variations to read, events in classes 1, 2 and 3 first, then class 0
    fn variations(self) -> impl Iterator<Item = Variation> {
        [
            (self.events.class1, Variation::Group60Var2),
            (self.events.class2, Variation::Group60Var3),
            (self.events.class3, Variation::Group60Var4),
            (self.class0, Variation::Group60Var1),
        ]
        .into_iter()
        .filter_map(|(enabled, variation)| enabled.then_some(variation))
    }

    pub(super) fn read_headers(self) -> impl Iterator<Item = ReadHeader> {
        self.variations()
            .map(|variation| ReadHeader::AllObjects { variation })
    }
}
