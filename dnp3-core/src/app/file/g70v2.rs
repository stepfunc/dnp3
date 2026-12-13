// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::*;
use crate::app::format::free_format::FreeFormat;
use crate::app::format::WriteError;
use crate::app::Variation;
use scursor::{ReadCursor, WriteCursor};

/// Group 70 Variation 2 - authentication
///
/// This representation is borrowed from the underlying ASDU
#[derive(PartialEq, Eq)]
pub(crate) struct Group70Var2<'a> {
    pub(crate) auth_key: u32,
    pub(crate) user_name: &'a str,
    pub(crate) password: &'a str,
}

impl core::fmt::Debug for Group70Var2<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Group70Var2")
            .field("user_name", &self.user_name)
            .finish_non_exhaustive()
    }
}

impl<'a> Group70Var2<'a> {
    // the user name follows the fixed-size fields, which take 12 octets
    const USER_NAME_OFFSET: u16 = 12;

    pub(crate) fn format(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "\nuser name: {}", self.user_name)?;
        write!(f, "\npassword: <redacted>")?;
        format_auth_key(f, self.auth_key)
    }

    pub(crate) fn read(cursor: &mut ReadCursor<'a>) -> Result<Self, ReadError> {
        let user_name_offset = cursor.read_u16_le()?;
        let user_name_length = cursor.read_u16_le()?;
        let password_offset = cursor.read_u16_le()?;
        let password_length = cursor.read_u16_le()?;
        let auth_key = cursor.read_u32_le()?;

        // a response carries no strings, and zeros in their offsets and sizes (IEEE 1815-2012
        // 4.4.19)
        let fields = [
            user_name_offset,
            user_name_length,
            password_offset,
            password_length,
        ];
        if fields == [0; 4] {
            return Ok(Self {
                auth_key,
                user_name: "",
                password: "",
            });
        }

        if user_name_offset != Self::USER_NAME_OFFSET {
            return Err(ReadError::BadOffset {
                expected: Self::USER_NAME_OFFSET,
                actual: user_name_offset,
            });
        }

        let implied_password_offset = Self::USER_NAME_OFFSET
            .checked_add(user_name_length)
            .ok_or(ReadError::Overflow)?;
        if password_offset != implied_password_offset {
            return Err(ReadError::BadOffset {
                expected: implied_password_offset,
                actual: password_offset,
            });
        }

        let user_name_bytes = cursor.read_bytes(user_name_length.into())?;
        let password_bytes = cursor.read_bytes(password_length.into())?;

        let user_name = core::str::from_utf8(user_name_bytes)?;
        let password = core::str::from_utf8(password_bytes)?;

        Ok(Self {
            auth_key,
            user_name,
            password,
        })
    }
}

impl FreeFormat for Group70Var2<'_> {
    const VARIATION: Variation = Variation::Group70Var2;

    fn write(&self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        cursor.write_u16_le(Self::USER_NAME_OFFSET)?;
        let user_name_size = byte_length(self.user_name)?;
        cursor.write_u16_le(user_name_size)?;

        let password_offset = match Self::USER_NAME_OFFSET.checked_add(user_name_size) {
            None => return Err(WriteError::Overflow),
            Some(x) => x,
        };

        cursor.write_u16_le(password_offset)?;
        let password_size = byte_length(self.password)?;

        cursor.write_u16_le(password_size)?;
        cursor.write_u32_le(self.auth_key)?;
        cursor.write_bytes(self.user_name.as_bytes())?;
        cursor.write_bytes(self.password.as_bytes())?;

        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::{Group70Var2, ReadError};
    use crate::app::format::free_format::FreeFormat;
    use scursor::{ReadCursor, WriteCursor};

    const OBJECT: Group70Var2 = Group70Var2 {
        auth_key: 0xDEADCAFE,
        user_name: "root",
        password: "foo",
    };

    const DATA: &[u8] = &[
        12, // username string offset - always 12
        0,
        4, // username string size
        0,
        12 + 4, // password string offset
        0,
        3, // password string size
        0,
        0xFE, // authentication key
        0xCA,
        0xAD,
        0xDE,
        b'r', // username
        b'o',
        b'o',
        b't',
        b'f', // password
        b'o',
        b'o',
    ];

    #[test]
    fn encodes_known_bytes() {
        let mut buffer = [0; 64];
        let mut cursor = WriteCursor::new(&mut buffer);
        OBJECT.write(&mut cursor).unwrap();
        assert_eq!(cursor.written(), DATA);

        let mut cursor = ReadCursor::new(DATA);
        assert_eq!(Group70Var2::read(&mut cursor).unwrap(), OBJECT);
        assert!(cursor.is_empty());
    }

    // catches a response without strings rejected, in the form the standard gives (IEEE 1815-2012
    // Example 4-34) or with the offsets of empty strings, or its auth key misplaced or left unread
    #[test]
    fn decodes_a_response_without_strings() {
        for offsets in [0, 12] {
            let object = [offsets, 0, 0, 0, offsets, 0, 0, 0, 0xAA, 0xBB, 0xCC, 0xDD];
            let mut cursor = ReadCursor::new(&object);
            assert_eq!(
                Group70Var2::read(&mut cursor).unwrap(),
                Group70Var2 {
                    auth_key: 0xDDCCBBAA,
                    user_name: "",
                    password: "",
                },
                "offsets of {offsets}"
            );
            assert!(cursor.is_empty());
        }
    }

    // catches an object taken for one without strings when any one of its offsets and sizes isn't
    // zero
    #[test]
    fn rejects_an_object_with_one_offset_or_size_that_isnt_zero() {
        for field in 0..4 {
            let mut object = [0; 12];
            object[field * 2] = 12;
            let mut cursor = ReadCursor::new(&object);
            assert_eq!(
                Group70Var2::read(&mut cursor),
                Err(ReadError::BadOffset {
                    expected: 12,
                    actual: 0
                }),
                "field {field}"
            );
        }
    }
}
