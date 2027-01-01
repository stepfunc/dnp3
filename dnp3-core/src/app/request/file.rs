// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! How a master writes the file objects, which are free-format

use scursor::WriteCursor;

use crate::app::Variation;
use crate::app::file::*;

pub(crate) trait FreeFormat {
    const VARIATION: Variation;

    fn write(&self, cursor: &mut WriteCursor) -> Result<(), WriteError>;
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum WriteError {
    /// cursor error
    WriteError(scursor::WriteError),
    /// provided data would overflow a numeric representation
    Overflow,
}

impl From<scursor::WriteError> for WriteError {
    fn from(value: scursor::WriteError) -> Self {
        Self::WriteError(value)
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

impl FreeFormat for Group70Var3<'_> {
    const VARIATION: Variation = Variation::Group70Var3;

    fn write(&self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        cursor.write_u16_le(Self::FILE_NAME_OFFSET)?;
        cursor.write_u16_le(byte_length(self.file_name)?)?;
        self.time_of_creation.write(cursor)?;
        self.permissions.write(cursor)?;
        cursor.write_u32_le(self.auth_key)?;
        cursor.write_u32_le(self.file_size)?;
        cursor.write_u16_le(self.mode.to_u16())?;
        cursor.write_u16_le(self.max_block_size)?;
        cursor.write_u16_le(self.request_id)?;
        cursor.write_bytes(self.file_name.as_bytes())?;
        Ok(())
    }
}

impl FreeFormat for Group70Var4<'_> {
    const VARIATION: Variation = Variation::Group70Var4;

    fn write(&self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        cursor.write_u32_le(self.file_handle)?;
        cursor.write_u32_le(self.file_size)?;
        cursor.write_u16_le(self.max_block_size)?;
        cursor.write_u16_le(self.request_id)?;
        cursor.write_u8(self.status_code.to_u8())?;
        cursor.write_bytes(self.text)?;
        Ok(())
    }
}

impl FreeFormat for Group70Var5<'_> {
    const VARIATION: Variation = Variation::Group70Var5;

    fn write(&self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        cursor.write_u32_le(self.file_handle)?;
        cursor.write_u32_le(self.block_number)?;
        cursor.write_bytes(self.file_data)?;
        Ok(())
    }
}

impl FreeFormat for Group70Var7<'_> {
    const VARIATION: Variation = Variation::Group70Var7;

    fn write(&self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        cursor.write_u16_le(Self::FILE_NAME_OFFSET)?;
        cursor.write_u16_le(byte_length(self.file_name)?)?;
        cursor.write_u16_le(self.file_type.to_u16())?;
        cursor.write_u32_le(self.file_size)?;
        self.time_of_creation.write(cursor)?;
        self.permissions.write(cursor)?;
        cursor.write_u16_le(self.request_id)?;
        cursor.write_bytes(self.file_name.as_bytes())?;
        Ok(())
    }
}

impl FileType {
    pub(in crate::app) fn to_u16(self) -> u16 {
        match self {
            FileType::Directory => 0,
            FileType::File => 1,
            FileType::Other(x) => x,
        }
    }
}

impl FileMode {
    pub(in crate::app) fn to_u16(self) -> u16 {
        match self {
            Self::Null => 0,
            Self::Read => 1,
            Self::Write => 2,
            Self::Append => 3,
            Self::Reserved(x) => x,
        }
    }
}

impl PermissionSet {
    fn value(self) -> u16 {
        let mut x = 0;
        if self.execute {
            x |= 0b001;
        }
        if self.write {
            x |= 0b010;
        }
        if self.read {
            x |= 0b100;
        }
        x
    }
}

impl Permissions {
    fn value(self) -> u16 {
        self.world.value() | (self.group.value() << 3) | (self.owner.value() << 6)
    }

    pub(crate) fn write(&self, cursor: &mut WriteCursor) -> Result<(), scursor::WriteError> {
        cursor.write_u16_le(self.value())
    }
}

impl FileStatus {
    pub(crate) fn to_u8(self) -> u8 {
        match self {
            FileStatus::Success => 0,
            FileStatus::PermissionDenied => 1,
            FileStatus::InvalidMode => 2,
            FileStatus::FileNotFound => 3,
            FileStatus::FileLocked => 4,
            FileStatus::TooManyOpen => 5,
            FileStatus::InvalidHandle => 6,
            FileStatus::WriteBlockSize => 7,
            FileStatus::CommLost => 8,
            FileStatus::CannotAbort => 9,
            FileStatus::NotOpened => 16,
            FileStatus::HandleExpired => 17,
            FileStatus::BufferOverrun => 18,
            FileStatus::Fatal => 19,
            FileStatus::BlockSeq => 20,
            FileStatus::Undefined => 255,
            FileStatus::Other(x) => x,
        }
    }
}

/// The length of `s` in bytes, which a g70 object writes as a `u16`
fn byte_length(s: &str) -> Result<u16, WriteError> {
    u16::try_from(s.len()).map_err(|_| WriteError::Overflow)
}
