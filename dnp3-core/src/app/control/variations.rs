// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//  _   _         ______    _ _ _   _             _ _ _
// | \ | |       |  ____|  | (_) | (_)           | | | |
// |  \| | ___   | |__   __| |_| |_ _ _ __   __ _| | | |
// | . ` |/ _ \  |  __| / _` | | __| | '_ \ / _` | | | |
// | |\  | (_) | | |___| (_| | | |_| | | | | (_| |_|_|_|
// |_| \_|\___/  |______\__,_|_|\__|_|_| |_|\__, (_|_|_)
//                                           __/ |
//                                          |___/
//
// This file is auto-generated. Do not edit manually
//

use crate::app::parse::traits::{FixedSize, FixedSizeVariation};
use crate::app::control::{CommandStatus, ControlCode};
use crate::app::Variation;

use scursor::*;

/// Analog Output - Double-precision floating point
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Group41Var4 {
    /// value field of the variation
    pub value: f64,
    /// status field of the variation
    pub status: CommandStatus,
}

/// Analog Output - Single-precision floating point
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Group41Var3 {
    /// value field of the variation
    pub value: f32,
    /// status field of the variation
    pub status: CommandStatus,
}

/// Analog Output - 16-bit
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Group41Var2 {
    /// value field of the variation
    pub value: i16,
    /// status field of the variation
    pub status: CommandStatus,
}

/// Analog Output - 32-bit
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Group41Var1 {
    /// value field of the variation
    pub value: i32,
    /// status field of the variation
    pub status: CommandStatus,
}

/// Binary Output Command - Control relay output block
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Group12Var1 {
    /// code field of the variation
    pub code: ControlCode,
    /// count field of the variation
    pub count: u8,
    /// on_time field of the variation
    pub on_time: u32,
    /// off_time field of the variation
    pub off_time: u32,
    /// status field of the variation
    pub status: CommandStatus,
}


impl FixedSize for Group41Var4 {
    const SIZE: u8 = 9;
    fn read(cursor: &mut ReadCursor) -> Result<Self, ReadError> {
        Ok(
            Group41Var4 {
                value: cursor.read_f64_le()?,
                status: CommandStatus::from(cursor.read_u8()?),
            }
        )
    }
    fn write(&self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        cursor.write_f64_le(self.value)?;
        self.status.write(cursor)?;
        Ok(())
    }
}

impl FixedSize for Group41Var3 {
    const SIZE: u8 = 5;
    fn read(cursor: &mut ReadCursor) -> Result<Self, ReadError> {
        Ok(
            Group41Var3 {
                value: cursor.read_f32_le()?,
                status: CommandStatus::from(cursor.read_u8()?),
            }
        )
    }
    fn write(&self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        cursor.write_f32_le(self.value)?;
        self.status.write(cursor)?;
        Ok(())
    }
}

impl FixedSize for Group41Var2 {
    const SIZE: u8 = 3;
    fn read(cursor: &mut ReadCursor) -> Result<Self, ReadError> {
        Ok(
            Group41Var2 {
                value: cursor.read_i16_le()?,
                status: CommandStatus::from(cursor.read_u8()?),
            }
        )
    }
    fn write(&self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        cursor.write_i16_le(self.value)?;
        self.status.write(cursor)?;
        Ok(())
    }
}

impl FixedSize for Group41Var1 {
    const SIZE: u8 = 5;
    fn read(cursor: &mut ReadCursor) -> Result<Self, ReadError> {
        Ok(
            Group41Var1 {
                value: cursor.read_i32_le()?,
                status: CommandStatus::from(cursor.read_u8()?),
            }
        )
    }
    fn write(&self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        cursor.write_i32_le(self.value)?;
        self.status.write(cursor)?;
        Ok(())
    }
}

impl FixedSize for Group12Var1 {
    const SIZE: u8 = 11;
    fn read(cursor: &mut ReadCursor) -> Result<Self, ReadError> {
        Ok(
            Group12Var1 {
                code: ControlCode::from(cursor.read_u8()?),
                count: cursor.read_u8()?,
                on_time: cursor.read_u32_le()?,
                off_time: cursor.read_u32_le()?,
                status: CommandStatus::from(cursor.read_u8()?),
            }
        )
    }
    fn write(&self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        cursor.write_u8(self.code.as_u8())?;
        cursor.write_u8(self.count)?;
        cursor.write_u32_le(self.on_time)?;
        cursor.write_u32_le(self.off_time)?;
        self.status.write(cursor)?;
        Ok(())
    }
}


impl core::fmt::Display for Group41Var4 {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "value: {} status: {:?}", self.value, self.status)
    }
}

impl core::fmt::Display for Group41Var3 {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "value: {} status: {:?}", self.value, self.status)
    }
}

impl core::fmt::Display for Group41Var2 {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "value: {} status: {:?}", self.value, self.status)
    }
}

impl core::fmt::Display for Group41Var1 {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "value: {} status: {:?}", self.value, self.status)
    }
}

impl core::fmt::Display for Group12Var1 {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "code: {} count: {} on_time: {} off_time: {} status: {:?}", self.code, self.count, self.on_time, self.off_time, self.status)
    }
}


impl FixedSizeVariation for Group41Var4 {
    const VARIATION : Variation = Variation::Group41Var4;
}

impl FixedSizeVariation for Group41Var3 {
    const VARIATION : Variation = Variation::Group41Var3;
}

impl FixedSizeVariation for Group41Var2 {
    const VARIATION : Variation = Variation::Group41Var2;
}

impl FixedSizeVariation for Group41Var1 {
    const VARIATION : Variation = Variation::Group41Var1;
}

impl FixedSizeVariation for Group12Var1 {
    const VARIATION : Variation = Variation::Group12Var1;
}

