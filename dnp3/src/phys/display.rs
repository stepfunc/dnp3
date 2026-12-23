// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::fmt::{Display, Write};

use crate::decode::PhysDecodeLevel;

/// What a read or a write of `data` logs at `level`
pub(crate) fn display_phys(level: PhysDecodeLevel, data: &[u8]) -> impl Display + '_ {
    std::fmt::from_fn(move |f| {
        write!(f, "{} bytes", data.len())?;
        if level.data_enabled() {
            format_bytes(f, data)?;
        }
        Ok(())
    })
}

/// Write `bytes` in hexadecimal, each line of them on a new line
fn format_bytes(f: &mut std::fmt::Formatter, bytes: &[u8]) -> std::fmt::Result {
    const BYTES_PER_LINE: usize = 18;
    let (whole, rest) = bytes.as_chunks::<BYTES_PER_LINE>();
    let lines = whole
        .iter()
        .map(<[u8; BYTES_PER_LINE]>::as_slice)
        .chain((!rest.is_empty()).then_some(rest));
    for line in lines {
        writeln!(f)?;
        let mut first = true;
        for byte in line {
            if !first {
                f.write_char(' ')?;
            }
            first = false;
            write!(f, "{byte:02X?}")?;
        }
    }
    Ok(())
}
