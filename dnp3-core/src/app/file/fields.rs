// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::fmt::Write;

use crate::app::format::WriteError;

/// The length of `s` in bytes, which a g70 object writes as a `u16`
pub(super) fn byte_length(s: &str) -> Result<u16, WriteError> {
    u16::try_from(s.len()).map_err(|_| WriteError::Overflow)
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
            for c in chunk.valid().chars() {
                // a string's Debug leaves an apostrophe as it is, but escape_debug escapes it
                match c {
                    '\'' => f.write_char(c)?,
                    _ => write!(f, "{}", c.escape_debug())?,
                }
            }
            for byte in chunk.invalid() {
                write!(f, "\\x{byte:02X}")?;
            }
        }
        f.write_str("\"")
    }
}

#[cfg(test)]
mod tests {
    use super::OptionalText;

    // catches text shown other than as a string's Debug shows it, such as an escaped apostrophe, or
    // an octet that isn't UTF-8 dropped, replaced or shown other than in hex
    #[test]
    fn optional_text_is_shown_as_a_string_with_its_other_octets_in_hex() {
        let text = OptionalText(b"can't \"open\"\n\xFFdone\xC3");
        assert_eq!(format!("{text:?}"), r#""can't \"open\"\n\xFFdone\xC3""#);
    }
}
