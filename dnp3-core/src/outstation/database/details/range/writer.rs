// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::measurement::{DoubleBit, ToVariation};
use crate::app::parse::traits::FixedSizeVariation;
use crate::app::variations::Variation;
use crate::app::QualifierCode;
use crate::outstation::database::details::range::traits::{
    StaticEncoder, StaticVariation, ToBit, ToDoubleBit, ToOctets,
};
use crate::outstation::patch::Patch;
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

    /// Write `value` at `index` in `variation`, failing if it doesn't fit
    pub(crate) fn write<T, V>(
        &mut self,
        index: u16,
        value: &T,
        variation: V,
    ) -> Result<(), BadWrite>
    where
        V: StaticVariation<T>,
    {
        variation.encode(Value {
            writer: self,
            index,
            value,
        })
    }

    /// write one object of `size` bytes, by `write`, at `index`
    fn write_object<F>(
        &mut self,
        index: u16,
        variation: Variation,
        size: usize,
        write: F,
    ) -> Result<(), BadWrite>
    where
        F: FnOnce(&mut WriteCursor) -> Result<(), WriteError>,
    {
        match continued(&mut self.header, variation, index) {
            Some(header) => {
                // checked first, so the object is written whole or not at all
                if self.cursor.remaining() < size {
                    return Err(BadWrite);
                }
                write(self.cursor)?;
                header.stop.value = index;
                Ok(())
            }
            None => self.start_header(variation, index, |cur| {
                write(cur)?;
                Ok(None)
            }),
        }
    }

    /// pack `value` at `index` into the header's byte, or a new byte
    fn write_packed<B>(
        &mut self,
        index: u16,
        variation: Variation,
        value: B,
    ) -> Result<(), BadWrite>
    where
        B: BitConverter,
    {
        match continued(&mut self.header, variation, index) {
            Some(header) => Ok(header.pack(self.cursor, index, value)?),
            None => self.start_header(variation, index, |cur| {
                // one value leaves room in the byte
                Ok(Some(PackedByte::start(cur, value)?))
            }),
        }
    }

    /// Finish the header in progress and start one at `index` in `variation`, with the first
    /// value written by `write_first`, which returns the byte it packed, if it packed one
    fn start_header<F>(
        &mut self,
        variation: Variation,
        index: u16,
        write_first: F,
    ) -> Result<(), BadWrite>
    where
        F: FnOnce(&mut WriteCursor) -> Result<Option<PackedByte>, WriteError>,
    {
        self.finish_header();
        let header = self.cursor.transaction(|cur| {
            variation.write(cur)?;
            QualifierCode::Range16.write(cur)?;
            cur.write_u16_le(index)?;
            let stop = Patch::reserve(cur, index)?;
            let byte = write_first(cur)?;
            Ok(Header {
                variation,
                stop,
                byte,
            })
        })?;
        self.header = Some(header);
        Ok(())
    }

    fn finish_header(&mut self) {
        if let Some(header) = self.header.take() {
            header.finish(self.cursor);
        }
    }
}

impl Drop for RangeWriter<'_, '_> {
    fn drop(&mut self) {
        self.finish_header();
    }
}

/// The header in progress, if the value at `index` in `variation` continues it
fn continued(header: &mut Option<Header>, variation: Variation, index: u16) -> Option<&mut Header> {
    header
        .as_mut()
        .filter(|header| header.variation == variation && is_consecutive(header.stop.value, index))
}

fn is_consecutive(last: u16, next: u16) -> bool {
    last.checked_add(1) == Some(next)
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
trait BitConverter: Copy {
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

/// Writes one value through the encoding its variation chooses
struct Value<'w, 'a, 'b, 'c, T> {
    writer: &'w mut RangeWriter<'a, 'b>,
    index: u16,
    value: &'c T,
}

impl<T> StaticEncoder<T> for Value<'_, '_, '_, '_, T> {
    type Output = Result<(), BadWrite>;

    fn fixed<V>(self) -> Self::Output
    where
        V: FixedSizeVariation,
        T: ToVariation<V>,
    {
        let value = self.value;
        self.writer
            .write_object(self.index, V::VARIATION, V::SIZE.into(), |cur| {
                value.to_variation().write(cur)
            })
    }

    fn bits(self, variation: Variation) -> Self::Output
    where
        T: ToBit,
    {
        self.writer
            .write_packed(self.index, variation, self.value.to_bit())
    }

    fn double_bits(self, variation: Variation) -> Self::Output
    where
        T: ToDoubleBit,
    {
        self.writer
            .write_packed(self.index, variation, self.value.to_double_bit())
    }

    fn octet_string(self) -> Self::Output
    where
        T: ToOctets,
    {
        let bytes = self.value.to_octets();
        let len = u8::try_from(bytes.len()).map_err(|_| BadWrite)?;
        self.writer
            .write_object(self.index, Variation::Group110(len), bytes.len(), |cur| {
                cur.write_bytes(bytes)
            })
    }
}

#[cfg(test)]
mod tests {
    use crate::app::measurement::*;
    use crate::outstation::database::variations::*;

    use super::*;

    fn binary(value: bool) -> BinaryInput {
        BinaryInput::new(value, Flags::ONLINE, Time::synchronized(0))
    }

    fn double_bit(bit: DoubleBit) -> DoubleBitBinaryInput {
        DoubleBitBinaryInput::new(bit, Flags::ONLINE, Time::synchronized(0))
    }

    #[test]
    fn can_write_two_bytes_of_g1v1() {
        let mut buffer = [0u8; 64];
        let mut cursor = WriteCursor::new(buffer.as_mut());

        let mut writer = RangeWriter::new(&mut cursor);

        let g1v1 = StaticBinaryInputVariation::Group1Var1;

        fn is_odd(index: u16) -> bool {
            index % 2 == 1
        }

        for index in 1..=9 {
            let value = binary(is_odd(index));
            writer.write(index, &value, g1v1).unwrap();
        }

        drop(writer);
        assert_eq!(
            cursor.written(),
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
        let mut buffer = [0u8; 64];
        let mut cursor = WriteCursor::new(buffer.as_mut());
        let mut writer = RangeWriter::new(&mut cursor);

        fn db_modulo(i: u16) -> DoubleBit {
            match i % 4 {
                0 => DoubleBit::Intermediate,
                1 => DoubleBit::DeterminedOff,
                2 => DoubleBit::DeterminedOn,
                _ => DoubleBit::Indeterminate,
            }
        }

        let g3v1 = StaticDoubleBitBinaryInputVariation::Group3Var1;

        for index in 1..=5 {
            let value = double_bit(db_modulo(index));
            writer.write(index, &value, g3v1).unwrap();
        }

        drop(writer);
        assert_eq!(
            cursor.written(),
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
        let mut buffer = [0u8; 64];
        let mut cursor = WriteCursor::new(buffer.as_mut());
        let mut writer = RangeWriter::new(&mut cursor);

        fn db_modulo(i: u16) -> DoubleBit {
            match i % 4 {
                0 => DoubleBit::Intermediate,
                1 => DoubleBit::DeterminedOff,
                2 => DoubleBit::DeterminedOn,
                _ => DoubleBit::Indeterminate,
            }
        }

        let g3v1 = StaticDoubleBitBinaryInputVariation::Group3Var1;

        for index in 1..=9 {
            let value = double_bit(db_modulo(index));
            writer.write(index, &value, g3v1).unwrap();
        }

        drop(writer);
        assert_eq!(
            cursor.written(),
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
        let mut buffer = [0xFFu8; 64];
        let mut cursor = WriteCursor::new(buffer.as_mut());
        let mut writer = RangeWriter::new(&mut cursor);

        let g1v1 = StaticBinaryInputVariation::Group1Var1;
        for (index, value) in [(5, true), (6, false), (7, true)] {
            writer.write(index, &binary(value), g1v1).unwrap();
        }

        drop(writer);
        assert_eq!(
            cursor.written(),
            [
                // g1v1 - 16-bit start/stop, 5 to 7
                1, 1, 0x01, 5, 0, 7, 0,
                // three values, the rest of the byte clear
                0b0000_0101,
            ]
        )
    }

    #[test]
    #[rustfmt::skip]
    fn switches_headers_with_same_index() {
        let mut buffer = [0u8; 64];
        let mut cursor = WriteCursor::new(buffer.as_mut());
        let mut writer = RangeWriter::new(&mut cursor);

        let g1v2 = StaticBinaryInputVariation::Group1Var2;

        writer.write(2, &binary(true), g1v2).unwrap();
        writer.write(2, &binary(true), g1v2).unwrap();


        drop(writer);
        assert_eq!(
            cursor.written(),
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
        let mut buffer = [0u8; 64];
        let mut cursor = WriteCursor::new(buffer.as_mut());

        let g1v2 = StaticBinaryInputVariation::Group1Var2;
        let mut writer = RangeWriter::new(&mut cursor);
        writer.write(65535, &binary(true), g1v2).unwrap();
        writer.write(0, &binary(true), g1v2).unwrap();
        drop(writer);

        let g1v1 = StaticBinaryInputVariation::Group1Var1;
        let mut writer = RangeWriter::new(&mut cursor);
        writer.write(65535, &binary(true), g1v1).unwrap();
        writer.write(0, &binary(true), g1v1).unwrap();

        drop(writer);
        assert_eq!(
            cursor.written(),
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
        let mut buffer = [0u8; 64];
        let mut cursor = WriteCursor::new(buffer.as_mut());
        let mut writer = RangeWriter::new(&mut cursor);

        let g1v2 = StaticBinaryInputVariation::Group1Var2;

        writer.write(1, &binary(true), g1v2).unwrap();
        writer.write(3, &binary(true), g1v2).unwrap();

        drop(writer);
        assert_eq!(
            cursor.written(),
            [
                // g1v2 - 16-bit start/stop
                1, 2, 0x01, 1, 0, 1, 0, 0x81,
                // same header but with index == 3
                1, 2, 0x01, 3, 0, 3, 0, 0x81,
            ]
        )
    }
}
