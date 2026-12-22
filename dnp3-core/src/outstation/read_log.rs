// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::BadAttribute;
use crate::app::{QualifierCode, Variation};
use crate::outstation::database::details::attrs;
use crate::outstation::database::details::event::log::{log_unsendable, UnsendableEvent};
use crate::outstation::session::queued;
use crate::outstation::target::{self, Unsupported};
use crate::util::skipped::Count;

/// What the code covered by the no-panic check can log as it selects and writes the response to a
/// READ, or writes an unsolicited response
///
/// Code the check doesn't cover logs directly. This is a type parameter, since an implementation is
/// behavior without data. Each method takes the typed values of one diagnostic, so that an
/// implementation that logs nothing formats nothing. [`Tracing`] logs each one from the module that
/// raises it.
pub(crate) trait ReadLog {
    /// The first header of the request that READ doesn't support, and how many
    fn unsupported_headers(header: Unsupported, count: Count);
    /// An attribute that can't be encoded, which the response skips
    fn attr_not_encodable(err: BadAttribute);
    /// The first header of a READ that doesn't fit the header limit, and how many
    fn header_capacity(max: usize, header: (Variation, QualifierCode), count: Count);
    /// An event that can't fit an empty fragment of the response, which is removed
    fn event_unsendable(event: UnsendableEvent);
}

/// Logs each diagnostic
pub(crate) struct Tracing;

impl ReadLog for Tracing {
    fn unsupported_headers(header: Unsupported, count: Count) {
        target::log_unsupported(crate::app::FunctionCode::Read, header, count);
    }

    fn attr_not_encodable(err: BadAttribute) {
        attrs::log_not_encodable(err);
    }

    fn header_capacity(max: usize, header: (Variation, QualifierCode), count: Count) {
        queued::log_capacity(max, header, count);
    }

    fn event_unsendable(event: UnsendableEvent) {
        log_unsendable(event);
    }
}
