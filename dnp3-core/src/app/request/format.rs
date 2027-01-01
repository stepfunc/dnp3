// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! How a master writes requests

use scursor::{WriteCursor, WriteError};

use crate::app::format::patch::Patch;
use crate::app::format::write::HeaderWriter;
use crate::app::header::ControlField;
use crate::app::parse::prefix::Prefix;
use crate::app::parse::traits::{FixedSize, FixedSizeVariation, Index};
use crate::app::request::file::FreeFormat;
use crate::app::sequence::Sequence;
use crate::app::variations::Variation;
use crate::app::{FunctionCode, QualifierCode};

impl ControlField {
    pub(crate) fn request(seq: Sequence) -> Self {
        Self {
            fir: true,
            fin: true,
            con: false,
            uns: false,
            seq,
        }
    }

    pub(crate) fn unsolicited(seq: Sequence) -> Self {
        Self {
            fir: true,
            fin: true,
            con: false,
            uns: true,
            seq,
        }
    }
}

pub(crate) fn start_request<'a, 'b>(
    control: ControlField,
    function: FunctionCode,
    cursor: &'b mut WriteCursor<'a>,
) -> Result<HeaderWriter<'a, 'b>, WriteError> {
    cursor.write_u8(control.to_u8())?;
    cursor.write_u8(function.as_u8())?;
    Ok(HeaderWriter::new(cursor))
}

impl HeaderWriter<'_, '_> {
    pub(crate) fn write_all_objects_header(
        &mut self,
        variation: Variation,
    ) -> Result<(), WriteError> {
        variation.write(self.cursor)?;
        QualifierCode::AllObjects.write(self.cursor)?;
        Ok(())
    }

    pub(crate) fn write_limited_count<T>(
        &mut self,
        variation: Variation,
        count: T,
    ) -> Result<(), WriteError>
    where
        T: Index,
    {
        variation.write(self.cursor)?;
        T::WIDTH.count_qualifier().write(self.cursor)?;
        count.write(self.cursor)?;
        Ok(())
    }

    pub(crate) fn write_clear_restart(&mut self) -> Result<(), WriteError> {
        self.write_range_only(Variation::Group80Var1, 7u8, 7u8)?;
        self.cursor.write_u8(0)?;
        Ok(())
    }

    /// Write `items` in one count-and-prefix header, or nothing if there are none
    pub(crate) fn write_prefixed_items<'c, V, I, It>(&mut self, items: It) -> Result<(), WriteError>
    where
        V: FixedSizeVariation + 'c,
        I: Index + 'c,
        It: IntoIterator<Item = &'c (V, I)>,
    {
        let mut writer = PrefixWriter::new(self.cursor);
        for (value, index) in items {
            writer.write(*value, *index)?;
        }
        Ok(())
    }

    pub(crate) fn write_free_format<T: FreeFormat>(&mut self, value: &T) -> Result<(), WriteError> {
        T::VARIATION.write(self.cursor)?;
        QualifierCode::FreeFormat16.write(self.cursor)?;
        self.cursor.write_u8(1)?; // count of 1
        let length_pos = self.cursor.position();
        self.cursor.skip(2)?; // come back and write this after
        let object_start = self.cursor.position();
        value.write(self.cursor)?;
        let length = self
            .cursor
            .position()
            .checked_sub(object_start)
            .ok_or(WriteError::NumericOverflow)?;
        let length = u16::try_from(length).map_err(|_| WriteError::NumericOverflow)?;
        self.cursor
            .at_pos(length_pos, |cur| cur.write_u16_le(length))?;
        Ok(())
    }
}

/// Writes one count-and-prefix header of a fixed-size variation an item at a time, patching its
/// count when dropped. An empty header is never written: the header starts with its first item.
struct PrefixWriter<'a, 'b, I, V>
where
    I: Index,
    V: FixedSizeVariation,
{
    cursor: &'a mut WriteCursor<'b>,
    /// the header's count, once its first item is written
    count: Option<Patch<I>>,
    _phantom: core::marker::PhantomData<V>,
}

impl<'a, 'b, I, V> PrefixWriter<'a, 'b, I, V>
where
    I: Index,
    V: FixedSizeVariation,
{
    fn new(cursor: &'a mut WriteCursor<'b>) -> Self {
        Self {
            cursor,
            count: None,
            _phantom: core::marker::PhantomData,
        }
    }

    /// Write `value` at `index`, starting the header with the first, failing if it doesn't fit
    fn write(&mut self, value: V, index: I) -> Result<(), WriteError> {
        let item = Prefix { index, value };
        let Some(count) = &mut self.count else {
            let count = self.cursor.transaction(|cur| {
                V::VARIATION.write(cur)?;
                I::COUNT_AND_PREFIX_QUALIFIER.write(cur)?;
                let count = Patch::reserve(cur, I::from(1))?;
                item.write(cur)?;
                Ok(count)
            })?;
            self.count = Some(count);
            return Ok(());
        };

        let next = (count.value.widen_to_u16().checked_add(1))
            .and_then(|next| I::try_from(next).ok())
            .ok_or(WriteError::NumericOverflow)?;
        self.cursor.transaction(|cur| item.write(cur))?;
        count.value = next;
        Ok(())
    }
}

impl<I, V> Drop for PrefixWriter<'_, '_, I, V>
where
    I: Index,
    V: FixedSizeVariation,
{
    fn drop(&mut self) {
        if let Some(count) = self.count.take() {
            count.finish(self.cursor);
        }
    }
}

#[cfg(test)]
mod test {
    use crate::app::control::Group41Var2;
    use crate::app::file::Group70Var5;
    use crate::app::sequence::Sequence;
    use scursor::WriteCursor;

    use super::*;

    #[test]
    fn prefixed_items_fail_when_the_count_overflows_the_index_type() {
        let items: Vec<(Group41Var2, u8)> =
            (0..=u8::MAX).map(|i| (Group41Var2::new(513), i)).collect();
        let mut buffer = [0u8; 2048];

        let mut cursor = WriteCursor::new(&mut buffer);
        let mut writer = HeaderWriter::new(&mut cursor);
        writer.write_prefixed_items(items.iter().take(255)).unwrap();

        let mut cursor = WriteCursor::new(&mut buffer);
        let mut writer = HeaderWriter::new(&mut cursor);
        assert_eq!(
            writer.write_prefixed_items(items.iter()),
            Err(scursor::WriteError::NumericOverflow)
        );
    }

    #[test]
    fn prefixed_items_with_two_byte_indices_count_past_255() {
        let items: Vec<(Group41Var2, u16)> = (0..256).map(|i| (Group41Var2::new(513), i)).collect();
        let mut buffer = [0u8; 2048];

        let mut cursor = WriteCursor::new(&mut buffer);
        let mut writer = HeaderWriter::new(&mut cursor);
        writer.write_prefixed_items(items.iter()).unwrap();

        // g41v2, two-byte count and prefix, 256 objects
        assert_eq!(buffer[..5], [41, 2, 0x28, 0x00, 0x01]);
    }

    #[test]
    fn prefixed_items_write_no_header_when_there_are_none() {
        let items: Vec<(Group41Var2, u8)> = Vec::new();
        let mut buffer = [0u8; 16];

        let mut cursor = WriteCursor::new(&mut buffer);
        let mut writer = HeaderWriter::new(&mut cursor);
        writer.write_prefixed_items(items.iter()).unwrap();
        assert_eq!(cursor.position(), 0);
    }

    #[test]
    fn formats_clear_restart_write() {
        let mut buffer = [0; 8];
        let mut cursor = WriteCursor::new(&mut buffer);
        start_request(
            ControlField::request(Sequence::new(1)),
            FunctionCode::Write,
            &mut cursor,
        )
        .unwrap()
        .write_clear_restart()
        .unwrap();

        assert_eq!(cursor.written(), [0xC1, 0x02, 80, 1, 0, 7, 7, 0]);
    }

    #[test]
    fn writes_free_format() {
        let mut buffer: [u8; 100] = [0; 100];
        let mut cursor = WriteCursor::new(&mut buffer);

        let mut writer = HeaderWriter::new(&mut cursor);
        let data = Group70Var5 {
            file_handle: 0xFFEEDDCC,
            block_number: 0x01ABCDEF,
            file_data: b"hi",
        };

        writer.write_free_format(&data).unwrap();

        assert_eq!(
            cursor.written(),
            [
                70, 5, 0x5B, // var and qualifier
                0x01, // count
                10, 0, // length
                0xCC, 0xDD, 0xEE, 0xFF, 0xEF, 0xCD, 0xAB, 0x01, b'h', b'i'
            ]
        );
    }
}
