// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A subscriber that formats every event and throws the text away, so a case that logs runs the
//! code that decodes what the master sends and receives for its log

use std::cell::Cell;
use std::fmt::{self, Debug, Write};
use std::sync::Once;

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::{set_global_default, Interest};
use tracing::{Event, Metadata, Subscriber};

thread_local! {
    /// whether the case running on this thread logs
    static ENABLED: Cell<bool> = const { Cell::new(false) };
}

/// Format what the code on this thread logs while `enabled`, or skip it
pub(crate) fn enable(enabled: bool) {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        set_global_default(Discard).expect("no other subscriber");
    });
    ENABLED.with(|x| x.set(enabled));
}

struct Discard;

/// Formats each field into nothing
struct Sink;

impl Write for Sink {
    fn write_str(&mut self, _: &str) -> fmt::Result {
        Ok(())
    }
}

impl Visit for Sink {
    fn record_debug(&mut self, _field: &Field, value: &dyn Debug) {
        let _ = write!(self, "{value:?}");
    }
}

impl Subscriber for Discard {
    fn register_callsite(&self, _: &'static Metadata<'static>) -> Interest {
        Interest::sometimes()
    }

    fn enabled(&self, _: &Metadata<'_>) -> bool {
        ENABLED.with(Cell::get)
    }

    fn new_span(&self, span: &Attributes<'_>) -> Id {
        span.record(&mut Sink);
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, values: &Record<'_>) {
        values.record(&mut Sink);
    }

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        event.record(&mut Sink);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}
