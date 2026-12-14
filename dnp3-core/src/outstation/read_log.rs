// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::attr::BadAttribute;
use crate::app::{QualifierCode, Variation};
use crate::outstation::database::details::attrs;
use crate::outstation::database::details::event::log::{log_unsendable, UnsendableEvent};
use crate::outstation::session::deferred;
use crate::outstation::target::{self, Unsupported};
use crate::util::skipped::Count;

/// The diagnostics that selecting and writing the response to a READ, or writing an unsolicited
/// response, can log
///
/// A type parameter, since an implementation is behavior without data. Each method takes the
/// typed values of one diagnostic, so that an implementation that logs nothing formats nothing.
/// [`Tracing`] logs each one from the module that raises it.
pub(crate) trait ReadLog {
    /// The first header of the request that READ doesn't support, and how many
    fn unsupported_headers(header: Unsupported, count: Count);
    /// The attribute selections of a READ refused because they exceed the maximum per request
    fn attr_selection_full(max: usize, refused: usize);
    /// An attribute that can't be encoded, which the response skips
    fn attr_not_encodable(err: BadAttribute);
    /// The first header of a deferred READ that doesn't fit its queue, and how many
    fn deferred_capacity(max: usize, header: (Variation, QualifierCode), count: Count);
    /// An event that can't fit an empty fragment of the response, which is removed
    fn event_unsendable(event: UnsendableEvent);
}

/// Logs each diagnostic
pub(crate) struct Tracing;

impl ReadLog for Tracing {
    fn unsupported_headers(header: Unsupported, count: Count) {
        target::log_unsupported(crate::app::FunctionCode::Read, header, count);
    }

    fn attr_selection_full(max: usize, refused: usize) {
        attrs::log_selection_full(max, refused);
    }

    fn attr_not_encodable(err: BadAttribute) {
        attrs::log_not_encodable(err);
    }

    fn deferred_capacity(max: usize, header: (Variation, QualifierCode), count: Count) {
        deferred::log_capacity(max, header, count);
    }

    fn event_unsendable(event: UnsendableEvent) {
        log_unsendable(event);
    }
}
