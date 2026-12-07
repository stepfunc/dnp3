// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::BadAttribute;
use crate::app::QualifierCode;
use crate::outstation::database::details::range::static_db::IndexRange;

pub(crate) fn log_selection_full(max: usize) {
    tracing::warn!("READ exceeds max attribute headers ({max}) per request");
}

pub(crate) fn log_variation_with_all_objects(var: u8) {
    tracing::warn!(
        "Attribute variation {var} may not be used with {}",
        QualifierCode::AllObjects
    );
}

pub(crate) fn log_range_unsupported(range: IndexRange) {
    tracing::warn!("Attribute READ not supported with range: {range}");
}

pub(crate) fn log_not_encodable(err: BadAttribute) {
    tracing::error!("Unable to write attribute: {}", err);
}
