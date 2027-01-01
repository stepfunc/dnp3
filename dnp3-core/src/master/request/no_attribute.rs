// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Stands in for a request's device attributes in a build without them: a request never has one

use crate::app::format::write::HeaderWriter;
use crate::master::error::TaskErrorDetail;

#[derive(Clone, Debug)]
pub(super) struct AttributeHeader(!);

impl AttributeHeader {
    pub(super) fn format(&self, _writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        self.0
    }

    pub(super) fn validate(&self) -> Result<(), BadAttribute> {
        self.0
    }
}

/// An error that no request has
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum BadAttribute {}
