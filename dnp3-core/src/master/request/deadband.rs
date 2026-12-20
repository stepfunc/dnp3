// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::vec::Vec;

use crate::app::format::write::HeaderWriter;
use crate::app::parse::traits::Index;
use crate::app::variations::*;

/// Represents a single header in a WRITE request to modify dead-bands within the outstation
#[derive(Debug, Clone)]
pub struct DeadBandHeader {
    // hidden implementation
    pub(crate) inner: DeadBandHeaderVariants,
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
pub(crate) enum DeadBandHeaderVariants {
    /// 8-bit indices
    U8(DeadBands<u8>),
    /// 16-bit indices
    U16(DeadBands<u16>),
}

/// The dead-bands of a header, by variation
#[derive(Debug, Clone)]
pub(crate) enum DeadBands<I> {
    /// Group 34 variation 1
    V1(Vec<(Group34Var1, I)>),
    /// Group 34 variation 2
    V2(Vec<(Group34Var2, I)>),
    /// Group 34 variation 3
    V3(Vec<(Group34Var3, I)>),
}

impl<I: Index> DeadBands<I> {
    fn write(&self, writer: &mut HeaderWriter) -> Result<(), scursor::WriteError> {
        match self {
            Self::V1(x) => writer.write_prefixed_items(x.iter()),
            Self::V2(x) => writer.write_prefixed_items(x.iter()),
            Self::V3(x) => writer.write_prefixed_items(x.iter()),
        }
    }
}

#[cfg(test)]
mod tests {
    use scursor::WriteCursor;

    use super::*;

    #[test]
    fn writes_each_header_with_its_variation_and_index_width() {
        let headers = [
            DeadBandHeader::group34_var1_u8(vec![(1, 0x0201), (2, 0x0403)]),
            DeadBandHeader::group34_var1_u16(vec![(0x0102, 0x0605)]),
            DeadBandHeader::group34_var2_u8(vec![(3, 0x0A09_0807)]),
            DeadBandHeader::group34_var2_u16(vec![(0x0304, 0x0E0D_0C0B)]),
            DeadBandHeader::group34_var3_u8(vec![(5, 1.0)]),
            DeadBandHeader::group34_var3_u16(vec![(0x0506, -2.5), (0x0607, 0.0)]),
        ];

        let mut buffer = [0; 128];
        let mut cursor = WriteCursor::new(&mut buffer);
        let mut writer = HeaderWriter::new(&mut cursor);
        for header in &headers {
            header.write(&mut writer).unwrap();
        }

        assert_eq!(
            cursor.written(),
            [
                // g34v1, 1-byte count and prefix: two values
                34, 1, 0x17, 2, 1, 0x01, 0x02, 2, 0x03, 0x04, //
                // g34v1, 2-byte count and prefix
                34, 1, 0x28, 1, 0, 0x02, 0x01, 0x05, 0x06, //
                // g34v2, 1-byte count and prefix
                34, 2, 0x17, 1, 3, 0x07, 0x08, 0x09, 0x0A, //
                // g34v2, 2-byte count and prefix
                34, 2, 0x28, 1, 0, 0x04, 0x03, 0x0B, 0x0C, 0x0D, 0x0E, //
                // g34v3, 1-byte count and prefix: 1.0
                34, 3, 0x17, 1, 5, 0x00, 0x00, 0x80, 0x3F, //
                // g34v3, 2-byte count and prefix: -2.5 and 0.0
                34, 3, 0x28, 2, 0, 0x06, 0x05, 0x00, 0x00, 0x20, 0xC0, 0x07, 0x06, 0x00, 0x00, 0x00,
                0x00,
            ]
        );
    }
}
