// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::fmt::Display;

use crate::decode::{format_bytes, TransportDecodeLevel};
use crate::transport::header::Header;

/// What a segment of `header` and `payload` logs at `level`
pub(crate) fn display_segment(
    header: Header,
    payload: &[u8],
    level: TransportDecodeLevel,
) -> impl Display + '_ {
    core::fmt::from_fn(move |f| {
        if level.enabled() {
            write!(
                f,
                "FIN: {} FIR: {} SEQ: {} length: {}",
                header.fin,
                header.fir,
                header.seq.value(),
                payload.len()
            )?;
        }
        if level.payload_enabled() {
            format_bytes(f, payload.iter().copied())?;
        }
        Ok(())
    })
}
