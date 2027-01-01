// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::vec::Vec;

use crate::app::format::write::HeaderWriter;
use crate::app::request::format::PrefixCount;
use crate::app::variations::*;

/// Represents a single header in a WRITE request to modify dead-bands within the outstation
#[derive(Debug, Clone)]
pub struct DeadBandHeader {
    // hidden implementation
    inner: DeadBandHeaderVariants,
}

impl DeadBandHeader {
    /// Group 34 variation 1 with 8-bit index
    pub fn group34_var1_u8(dead_bands: Vec<(u8, u16)>) -> Self {
        let objects = objects(dead_bands, |value| Group34Var1 { value });
        Self::u8(DeadBands::V1(objects))
    }

    /// Group 34 variation 1 with 16-bit index
    pub fn group34_var1_u16(dead_bands: Vec<(u16, u16)>) -> Self {
        let objects = objects(dead_bands, |value| Group34Var1 { value });
        Self::u16(DeadBands::V1(objects))
    }

    /// Group 34 variation 2 with 8-bit index
    pub fn group34_var2_u8(dead_bands: Vec<(u8, u32)>) -> Self {
        let objects = objects(dead_bands, |value| Group34Var2 { value });
        Self::u8(DeadBands::V2(objects))
    }

    /// Group 34 variation 2 with 16-bit index
    pub fn group34_var2_u16(dead_bands: Vec<(u16, u32)>) -> Self {
        let objects = objects(dead_bands, |value| Group34Var2 { value });
        Self::u16(DeadBands::V2(objects))
    }

    /// Group 34 variation 3 with 8-bit index
    pub fn group34_var3_u8(dead_bands: Vec<(u8, f32)>) -> Self {
        let objects = objects(dead_bands, |value| Group34Var3 { value });
        Self::u8(DeadBands::V3(objects))
    }

    /// Group 34 variation 3 with 16-bit index
    pub fn group34_var3_u16(dead_bands: Vec<(u16, f32)>) -> Self {
        let objects = objects(dead_bands, |value| Group34Var3 { value });
        Self::u16(DeadBands::V3(objects))
    }

    /// Write the header's dead-bands, prefixed by their indices
    pub(crate) fn write(&self, writer: &mut HeaderWriter) -> Result<(), scursor::WriteError> {
        match &self.inner {
            DeadBandHeaderVariants::U8(x) => x.write(writer),
            DeadBandHeaderVariants::U16(x) => x.write(writer),
        }
    }

    fn u8(dead_bands: DeadBands<u8>) -> Self {
        Self {
            inner: DeadBandHeaderVariants::U8(dead_bands),
        }
    }

    fn u16(dead_bands: DeadBands<u16>) -> Self {
        Self {
            inner: DeadBandHeaderVariants::U16(dead_bands),
        }
    }
}

/// The objects for (index, value) pairs, each paired with its index
fn objects<I, T, V>(dead_bands: Vec<(I, T)>, object: impl Fn(T) -> V) -> Vec<(V, I)> {
    dead_bands
        .into_iter()
        .map(|(index, value)| (object(value), index))
        .collect()
}

/// A header of dead-bands, by the width of its indices
#[derive(Debug, Clone)]
enum DeadBandHeaderVariants {
    /// 8-bit indices
    U8(DeadBands<u8>),
    /// 16-bit indices
    U16(DeadBands<u16>),
}

/// The dead-bands of a header, by variation
#[derive(Debug, Clone)]
enum DeadBands<I> {
    /// Group 34 variation 1
    V1(Vec<(Group34Var1, I)>),
    /// Group 34 variation 2
    V2(Vec<(Group34Var2, I)>),
    /// Group 34 variation 3
    V3(Vec<(Group34Var3, I)>),
}

impl<I: PrefixCount> DeadBands<I> {
    fn write(&self, writer: &mut HeaderWriter) -> Result<(), scursor::WriteError> {
        match self {
            Self::V1(x) => writer.write_prefixed_items(x.iter()),
            Self::V2(x) => writer.write_prefixed_items(x.iter()),
            Self::V3(x) => writer.write_prefixed_items(x.iter()),
        }
    }
}
