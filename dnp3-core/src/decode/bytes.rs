// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::fmt::Write;

const BYTES_PER_DECODE_LINE: usize = 18;

pub(crate) fn format_bytes<I: IntoIterator<Item = u8>>(
    f: &mut core::fmt::Formatter,
    bytes: I,
) -> core::fmt::Result {
    for (i, byte) in bytes.into_iter().enumerate() {
        if i.is_multiple_of(BYTES_PER_DECODE_LINE) {
            writeln!(f)?;
        } else {
            f.write_char(' ')?;
        }
        write!(f, "{byte:02X?}")?;
    }
    Ok(())
}
