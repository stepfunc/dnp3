// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::error::AttrDefError;
use crate::app::attr::{AttrProp, OwnedAttribute};
use crate::outstation::database::Database;

#[cfg_attr(docsrs, doc(cfg(feature = "device-attributes")))]
impl Database {
    /// Define an attribute that will be exposed to the master
    pub fn define_attr(
        &mut self,
        prop: AttrProp,
        attr: OwnedAttribute,
    ) -> Result<(), AttrDefError> {
        self.get_attr_map()
            .define(prop, attr)
            .map_err(AttrDefError::from)
    }
}
