// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub(super) fn byte_length(s: &str) -> Result<u16, crate::app::format::Overflow> {
    // str.len() returns the length in bytes, which is equivalent to s.as_bytes().len()
    crate::app::format::to_u16(s.len())
}

/// a key of zero means no key, so only a nonzero key is a secret
pub(super) fn format_auth_key(f: &mut core::fmt::Formatter, key: u32) -> core::fmt::Result {
    if key == 0 {
        write!(f, "\nauth key: none")
    } else {
        write!(f, "\nauth key: <redacted>")
    }
}

/// The optional text of a status object, shown as a string with each octet that isn't UTF-8
/// escaped: the standard types it as octets and says masters accept any characters in it
/// (IEEE 1815-2012 A.27.4.2.2, A.27.6.2.2)
pub(crate) struct OptionalText<'a>(pub(crate) &'a [u8]);

impl core::fmt::Debug for OptionalText<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("\"")?;
        for chunk in self.0.utf8_chunks() {
            write!(f, "{}", chunk.valid().escape_debug())?;
            for byte in chunk.invalid() {
                write!(f, "\\x{byte:02X}")?;
            }
        }
        f.write_str("\"")
    }
}
