// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::QualifierCode;
use crate::app::format::patch::Patch;
use crate::app::measurement::{DoubleBit, OctetString};
use crate::app::parse::traits::FixedSizeVariation;
use crate::app::response::convert::ToVariation;
use crate::app::variations::Variation;
use crate::util::BadWrite;

use scursor::{WriteCursor, WriteError};

/// Writes the values of a range of points as 16-bit start and stop headers, starting a new
/// header when the variation changes or an index is skipped. A header's stop index, and its last
/// packed byte if it isn't full, are written once, when the next header starts or the writer is
/// dropped.
pub(crate) struct RangeWriter<'a, 'b> {
    cursor: &'a mut WriteCursor<'b>,
    header: Option<Header>,
}

impl<'a, 'b> RangeWriter<'a, 'b> {
    pub(crate) fn new(cursor: &'a mut WriteCursor<'b>) -> Self {
        Self {
            cursor,
            header: None,
        }
    }

    /// Write `value` at `index` in the fixed-size variation `V`, failing if it doesn't fit
    pub(crate) fn write_fixed<V, T>(&mut self, index: u16, value: &T) -> Result<(), BadWrite>
    where
        V: FixedSizeVariation,
        T: ToVariation<V>,
    {
        self.write_object(index, V::VARIATION, |cur| value.to_variation().write(cur))
    }

    /// Write `value` at `index` as an octet string, whose variation is its length, failing if it
    /// doesn't fit
    pub(crate) fn write_octets(&mut self, index: u16, value: &OctetString) -> Result<(), BadWrite> {
        self.write_object(index, Variation::Group110(value.len()), |cur| {
            cur.write_bytes(value.value())
        })
    }

    /// Pack `value` at `index` into the header's byte, or a new byte, failing if it doesn't fit
    pub(crate) fn write_packed<B>(
        &mut self,
        index: u16,
        variation: Variation,
        value: B,
    ) -> Result<(), BadWrite>
    where
        B: BitConverter,
    {
        self.finish_unless_continued(index, variation);
        if let Some(header) = &mut self.header {
            return Ok(header.pack(self.cursor, index, value)?);
        }
        let header = self.cursor.transaction(|cur| {
            let mut header = Header::start(cur, index, variation)?;
            // one value leaves room in the byte
            header.byte = Some(PackedByte::start(cur, value)?);
            Ok(header)
        })?;
        self.header = Some(header);
        Ok(())
    }

    /// Write one object, by `write`, at `index`, after a new header unless it continues the one in
    /// progress
    fn write_object<F>(
        &mut self,
        index: u16,
        variation: Variation,
        write: F,
    ) -> Result<(), BadWrite>
    where
        F: FnOnce(&mut WriteCursor) -> Result<(), WriteError>,
    {
        self.finish_unless_continued(index, variation);
        let started = self.cursor.transaction(|cur| {
            let started = match self.header {
                Some(_) => None,
                None => Some(Header::start(cur, index, variation)?),
            };
            write(cur)?;
            Ok(started)
        })?;
        match &mut self.header {
            Some(header) => header.stop.value = index,
            None => self.header = started,
        }
        Ok(())
    }

    /// Finish the header in progress unless the value at `index` in `variation` continues it
    fn finish_unless_continued(&mut self, index: u16, variation: Variation) {
        if let Some(header) = self
            .header
            .take_if(|header| !header.continues(index, variation))
        {
            header.finish(self.cursor);
        }
    }
}

impl Drop for RangeWriter<'_, '_> {
    fn drop(&mut self) {
        if let Some(header) = self.header.take() {
            header.finish(self.cursor);
        }
    }
}

/// A header in progress
struct Header {
    variation: Variation,
    /// the stop index, which is the index of the last value written
    stop: Patch<u16>,
    /// the byte of a packed variation that values are packed into, while it has room for one.
    /// The variation decides whether values are packed, so a header of a fixed-size variation
    /// never has one.
    byte: Option<PackedByte>,
}

impl Header {
    /// Write a header for the value at `index`, which follows it
    fn start(
        cursor: &mut WriteCursor,
        index: u16,
        variation: Variation,
    ) -> Result<Self, WriteError> {
        variation.write(cursor)?;
        QualifierCode::Range16.write(cursor)?;
        cursor.write_u16_le(index)?;
        Ok(Self {
            variation,
            stop: Patch::reserve(cursor, index)?,
            byte: None,
        })
    }

    /// true if the value at `index` in `variation` continues the header
    fn continues(&self, index: u16, variation: Variation) -> bool {
        self.variation == variation && self.stop.value.checked_add(1) == Some(index)
    }

    /// pack `value` at `index` into the header's byte, or a new byte if it has none
    fn pack<B>(&mut self, cursor: &mut WriteCursor, index: u16, value: B) -> Result<(), WriteError>
    where
        B: BitConverter,
    {
        let byte = match self.byte.take() {
            Some(byte) => byte.with(value),
            None => PackedByte::start(cursor, value)?,
        };
        self.byte = byte.finish_if_full(cursor);
        self.stop.value = index;
        Ok(())
    }

    fn finish(self, cursor: &mut WriteCursor) {
        if let Some(byte) = self.byte {
            byte.acc.finish(cursor);
        }
        self.stop.finish(cursor);
    }
}

/// A byte of packed values with room for another
struct PackedByte {
    /// the position of the next value within the byte, below 8
    bit_pos: u8,
    /// the values packed so far
    acc: Patch<u8>,
}

impl PackedByte {
    /// reserve a byte, with `value` as its first
    fn start<B>(cursor: &mut WriteCursor, value: B) -> Result<Self, WriteError>
    where
        B: BitConverter,
    {
        Ok(Self {
            bit_pos: B::NUM_BITS,
            acc: Patch::reserve(cursor, value.to_mask())?,
        })
    }

    /// the byte with `value` packed after the others
    fn with<B>(mut self, value: B) -> Self
    where
        B: BitConverter,
    {
        // `bit_pos` is below 8, so the shift doesn't wrap
        self.acc.value |= value.to_mask().wrapping_shl(self.bit_pos.into());
        self.bit_pos = self.bit_pos.saturating_add(B::NUM_BITS);
        self
    }

    /// the byte if it has room for another value, or `None` once it's written
    fn finish_if_full(self, cursor: &mut WriteCursor) -> Option<Self> {
        if self.bit_pos < 8 {
            return Some(self);
        }
        self.acc.finish(cursor);
        None
    }
}

/// A value packed into bytes, `NUM_BITS` at a time
pub(crate) trait BitConverter {
    const NUM_BITS: u8;
    fn to_mask(&self) -> u8;
}

impl BitConverter for bool {
    const NUM_BITS: u8 = 1;

    fn to_mask(&self) -> u8 {
        u8::from(*self)
    }
}

impl BitConverter for DoubleBit {
    const NUM_BITS: u8 = 2;

    fn to_mask(&self) -> u8 {
        self.to_byte()
    }
}

#[cfg(test)]
mod tests {
    use crate::app::measurement::*;
    use crate::outstation::database::variations::*;

    use super::*;
    use crate::outstation::database::details::range::traits::StaticVariation;

    /// the bytes `write` writes with a writer over 64 bytes of `fill`
    fn written<F>(fill: u8, write: F) -> Vec<u8>
    where
        F: FnOnce(&mut RangeWriter),
    {
        let mut buffer = [fill; 64];
        let mut cursor = WriteCursor::new(buffer.as_mut());
        let mut writer = RangeWriter::new(&mut cursor);
        write(&mut writer);
        drop(writer);
        cursor.written().to_vec()
    }

    fn binary(value: bool) -> BinaryInput {
        BinaryInput::new(value, Flags::ONLINE, Time::synchronized(0))
    }

    fn double_bit(bit: DoubleBit) -> DoubleBitBinaryInput {
        DoubleBitBinaryInput::new(bit, Flags::ONLINE, Time::synchronized(0))
    }

    fn db_modulo(i: u16) -> DoubleBit {
        match i % 4 {
            0 => DoubleBit::Intermediate,
            1 => DoubleBit::DeterminedOff,
            2 => DoubleBit::DeterminedOn,
            _ => DoubleBit::Indeterminate,
        }
    }

    #[test]
    fn can_write_two_bytes_of_g1v1() {
        fn is_odd(index: u16) -> bool {
            index % 2 == 1
        }

        let g1v1 = StaticBinaryInputVariation::Group1Var1;
        let bytes = written(0, |writer| {
            for index in 1..=9 {
                let value = binary(is_odd(index));
                g1v1.write(writer, index, &value).unwrap();
            }
        });

        assert_eq!(
            bytes,
            [
                // g1v1 - 16-bit start/stop
                1,
                1,
                0x01,
                // start
                1,
                0,
                // stop
                9,
                0,
                // first byte
                0b0101_0101,
                // second byte
                0b000_0001,
            ]
        )
    }

    #[test]
    fn can_write_two_bytes_of_g3v1() {
        let g3v1 = StaticDoubleBitBinaryInputVariation::Group3Var1;
        let bytes = written(0, |writer| {
            for index in 1..=5 {
                let value = double_bit(db_modulo(index));
                g3v1.write(writer, index, &value).unwrap();
            }
        });

        assert_eq!(
            bytes,
            [
                // g3v1 - 16-bit start/stop
                3,
                1,
                0x01,
                // start
                1,
                0,
                // stop
                5,
                0,
                // first byte
                0b0011_1001,
                // second byte
                0b000_0001,
            ]
        )
    }

    #[test]
    fn can_write_three_bytes_of_g3v1() {
        let g3v1 = StaticDoubleBitBinaryInputVariation::Group3Var1;
        let bytes = written(0, |writer| {
            for index in 1..=9 {
                let value = double_bit(db_modulo(index));
                g3v1.write(writer, index, &value).unwrap();
            }
        });

        assert_eq!(
            bytes,
            [
                // g3v1 - 16-bit start/stop
                3,
                1,
                0x01,
                // start
                1,
                0,
                // stop
                9,
                0,
                // first byte
                0b0011_1001,
                // second byte
                0b0011_1001,
                // third byte
                0b0000_0001,
            ]
        )
    }

    #[test]
    #[rustfmt::skip]
    fn writes_a_partial_byte_and_the_stop_over_stale_bytes() {
        let g1v1 = StaticBinaryInputVariation::Group1Var1;
        let bytes = written(0xFF, |writer| {
            for (index, value) in [(5, true), (6, false), (7, true)] {
                g1v1.write(writer, index, &binary(value)).unwrap();
            }
        });

        assert_eq!(
            bytes,
            [
                // g1v1 - 16-bit start/stop, 5 to 7
                1, 1, 0x01, 5, 0, 7, 0,
                // three values, the rest of the byte clear
                0b0000_0101,
            ]
        )
    }

    // catches a stop index or packed byte left unwritten when its value is zero, which only
    // stale bytes show
    #[test]
    #[rustfmt::skip]
    fn writes_a_zero_stop_and_byte_over_stale_bytes() {
        let g1v1 = StaticBinaryInputVariation::Group1Var1;
        let bytes = written(0xFF, |writer| {
            g1v1.write(writer, 0, &binary(false)).unwrap();
        });

        // g1v1 - 16-bit start/stop, 0 to 0, then a clear byte
        assert_eq!(bytes, [1, 1, 0x01, 0, 0, 0, 0, 0]);
    }

    #[test]
    #[rustfmt::skip]
    fn switches_headers_with_same_index() {
        let g1v2 = StaticBinaryInputVariation::Group1Var2;
        let bytes = written(0, |writer| {
            g1v2.write(writer, 2, &binary(true)).unwrap();
            g1v2.write(writer, 2, &binary(true)).unwrap();
        });

        assert_eq!(
            bytes,
            [
                // g1v2 - 16-bit start/stop
                1, 2, 0x01, 2, 0, 2, 0, 0x81,
                // same header
                1, 2, 0x01, 2, 0, 2, 0, 0x81,
            ]
        )
    }

    #[test]
    #[rustfmt::skip]
    fn index_zero_does_not_follow_the_last_index() {
        let g1v2 = StaticBinaryInputVariation::Group1Var2;
        let mut bytes = written(0, |writer| {
            g1v2.write(writer, 65535, &binary(true)).unwrap();
            g1v2.write(writer, 0, &binary(true)).unwrap();
        });

        let g1v1 = StaticBinaryInputVariation::Group1Var1;
        bytes.extend(written(0, |writer| {
            g1v1.write(writer, 65535, &binary(true)).unwrap();
            g1v1.write(writer, 0, &binary(true)).unwrap();
        }));

        assert_eq!(
            bytes,
            [
                // g1v2 at 65535, then a new header at 0
                1, 2, 0x01, 255, 255, 255, 255, 0x81,
                1, 2, 0x01, 0, 0, 0, 0, 0x81,
                // g1v1 the same
                1, 1, 0x01, 255, 255, 255, 255, 0x01,
                1, 1, 0x01, 0, 0, 0, 0, 0x01,
            ]
        )
    }

    #[test]
    #[rustfmt::skip]
    fn switches_headers_with_non_consecutive_indices() {
        let g1v2 = StaticBinaryInputVariation::Group1Var2;
        let bytes = written(0, |writer| {
            g1v2.write(writer, 1, &binary(true)).unwrap();
            g1v2.write(writer, 3, &binary(true)).unwrap();
        });

        assert_eq!(
            bytes,
            [
                // g1v2 - 16-bit start/stop
                1, 2, 0x01, 1, 0, 1, 0, 0x81,
                // same header but with index == 3
                1, 2, 0x01, 3, 0, 3, 0, 0x81,
            ]
        )
    }
}
