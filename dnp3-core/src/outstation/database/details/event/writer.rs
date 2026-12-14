// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::measurement::*;
use crate::app::parse::traits::{FixedSize, FixedSizeVariation};
use crate::app::variations::{Group51Var1, Group51Var2, Variation};
use crate::app::QualifierCode;
use crate::outstation::database::details::event::traits::{Encoder, EventVariation};
use crate::outstation::database::details::event::write_fn::{
    relative_to_cto, write_cto_first, write_fixed_size, write_octet_string, write_prefixed,
    ToVariationCto,
};
use crate::outstation::patch::Patch;

use crate::util::BadWrite;
use scursor::{WriteCursor, WriteError};

/// The object header that events are written in
#[derive(Copy, Clone, PartialEq)]
enum EventHeader {
    /// a variation whose events don't depend on each other
    Plain(Variation),
    /// a variation whose event times are relative to the common time object before the header
    Cto(Variation, Time),
}

impl EventHeader {
    fn variation(self) -> Variation {
        match self {
            Self::Plain(variation) => variation,
            Self::Cto(variation, _) => variation,
        }
    }
}

/// the header an event starts
struct StartHeader<'a, T>(&'a T);

impl<T> Encoder<T> for StartHeader<'_, T> {
    type Output = Result<EventHeader, WriteError>;

    fn fixed<V>(self) -> Self::Output
    where
        V: FixedSizeVariation,
        T: ToVariation<V>,
    {
        Ok(EventHeader::Plain(V::VARIATION))
    }

    fn cto<V>(self) -> Self::Output
    where
        V: FixedSizeVariation,
        T: ToVariationCto<V>,
    {
        Ok(EventHeader::Cto(
            V::VARIATION,
            Time::or_epoch(self.0.get_time()),
        ))
    }

    fn octet_string(self) -> Self::Output
    where
        T: AsRef<[u8]>,
    {
        let len = u8::try_from(self.0.as_ref().len()).map_err(|_| WriteError::NumericOverflow)?;
        Ok(EventHeader::Plain(Variation::Group111(len)))
    }
}

/// write an event as the first in the header it started
struct WriteFirst<'a, 'b, T> {
    cursor: &'a mut WriteCursor<'b>,
    event: &'a T,
    index: u16,
}

impl<T> Encoder<T> for WriteFirst<'_, '_, T> {
    type Output = Result<(), WriteError>;

    fn fixed<V>(self) -> Self::Output
    where
        V: FixedSizeVariation,
        T: ToVariation<V>,
    {
        write_fixed_size::<V, T>(self.cursor, self.event, self.index)
    }

    fn cto<V>(self) -> Self::Output
    where
        V: FixedSizeVariation,
        T: ToVariationCto<V>,
    {
        write_cto_first::<V, T>(self.cursor, self.event, self.index)
    }

    fn octet_string(self) -> Self::Output
    where
        T: AsRef<[u8]>,
    {
        write_octet_string(self.cursor, self.event.as_ref(), self.index)
    }
}

/// whether an event joined the header in progress
enum Continue {
    Ok,
    NewHeader,
}

/// write an event after others in a header, if the header can hold it
struct Append<'a, 'b, T> {
    cursor: &'a mut WriteCursor<'b>,
    event: &'a T,
    index: u16,
    header: EventHeader,
}

impl<T> Append<'_, '_, T> {
    /// Fail unless an event of `size` bytes fits with its index, so it's written whole or not at
    /// all
    fn fits(&self, size: usize) -> Result<(), BadWrite> {
        if self.cursor.remaining() < size.saturating_add(INDEX_SIZE) {
            return Err(BadWrite);
        }
        Ok(())
    }
}

/// the size of the 2-byte index before each event
const INDEX_SIZE: usize = 2;

impl<T> Encoder<T> for Append<'_, '_, T> {
    type Output = Result<Continue, BadWrite>;

    fn fixed<V>(self) -> Self::Output
    where
        V: FixedSizeVariation,
        T: ToVariation<V>,
    {
        if self.header != EventHeader::Plain(V::VARIATION) {
            return Ok(Continue::NewHeader);
        }
        self.fits(V::SIZE.into())?;
        write_fixed_size::<V, T>(self.cursor, self.event, self.index)?;
        Ok(Continue::Ok)
    }

    fn cto<V>(self) -> Self::Output
    where
        V: FixedSizeVariation,
        T: ToVariationCto<V>,
    {
        let EventHeader::Cto(variation, cto) = self.header else {
            return Ok(Continue::NewHeader);
        };
        if variation != V::VARIATION {
            return Ok(Continue::NewHeader);
        }
        let Some(relative) = relative_to_cto::<V, T>(self.event, cto) else {
            return Ok(Continue::NewHeader);
        };
        self.fits(V::SIZE.into())?;
        write_prefixed(self.cursor, &relative, self.index)?;
        Ok(Continue::Ok)
    }

    fn octet_string(self) -> Self::Output
    where
        T: AsRef<[u8]>,
    {
        let bytes = self.event.as_ref();
        let same_length = u8::try_from(bytes.len())
            .is_ok_and(|len| self.header == EventHeader::Plain(Variation::Group111(len)));
        if !same_length {
            return Ok(Continue::NewHeader);
        }
        self.fits(bytes.len())?;
        write_octet_string(self.cursor, bytes, self.index)?;
        Ok(Continue::Ok)
    }
}

/// A header in progress
struct Header {
    /// how its events are written
    kind: EventHeader,
    /// the number of events written
    count: Patch<u16>,
}

/// Writes events in count-and-prefix headers, starting a new header when an event can't join the
/// one in progress. A header's count is written once, when the next header starts or the writer
/// is dropped.
pub(crate) struct EventWriter<'a, 'b> {
    cursor: &'a mut WriteCursor<'b>,
    header: Option<Header>,
}

impl<'a, 'b> EventWriter<'a, 'b> {
    pub(crate) fn new(cursor: &'a mut WriteCursor<'b>) -> Self {
        Self {
            cursor,
            header: None,
        }
    }

    /// Write `event` at `index` in `variation`, or the variation it takes for the event, failing
    /// if it doesn't fit
    pub(crate) fn write<T, V>(
        &mut self,
        event: &T,
        index: u16,
        variation: V,
    ) -> Result<(), BadWrite>
    where
        V: EventVariation<T>,
    {
        let variation = variation.for_event(event);
        match self.append(event, index, variation)? {
            Continue::Ok => Ok(()),
            Continue::NewHeader => self.start_header(event, index, variation),
        }
    }

    /// Write `event` after the others of the header in progress, if it can join it
    fn append<T, V>(&mut self, event: &T, index: u16, variation: V) -> Result<Continue, BadWrite>
    where
        V: EventVariation<T>,
    {
        let Some(header) = &mut self.header else {
            return Ok(Continue::NewHeader);
        };
        // a header whose count is full needs a new header
        let Some(count) = header.count.value.checked_add(1) else {
            return Ok(Continue::NewHeader);
        };
        let append = variation.encode(Append {
            cursor: self.cursor,
            event,
            index,
            header: header.kind,
        })?;
        if let Continue::Ok = append {
            header.count.value = count;
        }
        Ok(append)
    }

    /// Finish the header in progress and start one with `event` as its first
    fn start_header<T, V>(&mut self, event: &T, index: u16, variation: V) -> Result<(), BadWrite>
    where
        V: EventVariation<T>,
    {
        let kind = variation.encode(StartHeader(event))?;
        self.finish_header();
        let count = self.cursor.transaction(|cursor| {
            if let EventHeader::Cto(_, cto) = kind {
                write_cto_header(cursor, cto)?;
            }
            kind.variation().write(cursor)?;
            QualifierCode::CountAndPrefix16.write(cursor)?;
            let count = Patch::reserve(cursor, 1)?;
            variation.encode(WriteFirst {
                cursor,
                event,
                index,
            })?;
            Ok(count)
        })?;
        self.header = Some(Header { kind, count });
        Ok(())
    }

    fn finish_header(&mut self) {
        if let Some(header) = self.header.take() {
            header.count.finish(self.cursor);
        }
    }
}

impl Drop for EventWriter<'_, '_> {
    fn drop(&mut self) {
        self.finish_header();
    }
}

fn write_cto_header(cursor: &mut WriteCursor, cto: Time) -> Result<(), WriteError> {
    let time = cto.timestamp();
    if cto.is_synchronized() {
        write_cto_object(cursor, &Group51Var1 { time })
    } else {
        write_cto_object(cursor, &Group51Var2 { time })
    }
}

fn write_cto_object<C>(cursor: &mut WriteCursor, cto: &C) -> Result<(), WriteError>
where
    C: FixedSize + FixedSizeVariation,
{
    C::VARIATION.write(cursor)?;
    cursor.write_u8(QualifierCode::Count8.as_u8())?;
    cursor.write_u8(1)?;
    cto.write(cursor)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::app::measurement::Flags;
    use crate::outstation::database::variations::*;

    use super::*;

    /// the bytes `write` writes with a writer over a buffer of `size` bytes
    fn written<F>(size: usize, write: F) -> Vec<u8>
    where
        F: FnOnce(&mut EventWriter),
    {
        let mut buffer = vec![0u8; size];
        let mut cursor = WriteCursor::new(&mut buffer);
        let mut writer = EventWriter::new(&mut cursor);
        write(&mut writer);
        drop(writer);
        cursor.written().to_vec()
    }

    #[test]
    fn can_write_g2v1_x2() {
        let value = BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0));
        let write = |writer: &mut EventWriter, index| {
            writer
                .write(&value, index, EventBinaryInputVariation::Group2Var1)
                .unwrap();
        };

        assert_eq!(
            written(32, |writer| write(writer, 6)),
            &[
                // g2v3 (count == 1) (index == 6) (flags == 0x81)
                2, 1, 0x28, 0x01, 0x00, 0x06, 0x00, 0x81
            ]
        );

        assert_eq!(
            written(32, |writer| {
                write(writer, 6);
                write(writer, 7);
            }),
            &[
                // same as before but with count == 2
                2, 1, 0x28, 0x02, 0x00, 0x06, 0x00, 0x81, // next index and value
                0x07, 0x00, 0x81
            ]
        );
    }

    #[test]
    fn rolls_back_cursor_when_out_of_space() {
        let expected = [
            // g2v3 (count == 1) (index == 6) (flags == 0x81)
            2, 1, 0x28, 0x01, 0x00, 0x06, 0x00, 0x81,
        ];

        let binary = BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0));
        let write_binary = |writer: &mut EventWriter| {
            writer
                .write(&binary, 6, EventBinaryInputVariation::Group2Var1)
                .unwrap();
        };

        assert_eq!(written(9, write_binary), &expected);

        let analog = AnalogInput::new(32.0, Flags::ONLINE, Time::synchronized(0));
        let bytes = written(9, |writer| {
            write_binary(writer);
            // not enough space to write analog header
            assert!(writer
                .write(&analog, 7, EventAnalogInputVariation::Group32Var1)
                .is_err());
        });
        // written data should be the same
        assert_eq!(bytes, &expected);
    }

    #[test]
    fn can_write_g2v1_then_g32v1() {
        let binary = BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0));
        let analog = AnalogInput::new(27.0, Flags::ONLINE, Time::synchronized(27));
        let write_binary = |writer: &mut EventWriter| {
            writer
                .write(&binary, 6, EventBinaryInputVariation::Group2Var1)
                .unwrap();
        };

        assert_eq!(
            written(32, write_binary),
            &[
                // g1v2 count == 1
                2, 1, 0x28, 0x01, 0x00, 0x06, 0x00, 0x81
            ]
        );

        assert_eq!(
            written(32, |writer| {
                write_binary(writer);
                writer
                    .write(&analog, 7, EventAnalogInputVariation::Group32Var1)
                    .unwrap();
            }),
            &[
                // same as before
                2, 1, 0x28, 0x01, 0x00, 0x06, 0x00, 0x81,
                // g32v1 (count == 1) (index == 7) (flags == 0x01) (value == 27)
                32, 1, 0x28, 0x01, 0x00, 7, 0, 0x01, 27, 0, 0, 0
            ]
        );
    }

    #[test]
    fn can_write_multiple_g2v3() {
        let first = BinaryInput::new(true, Flags::ONLINE, Time::synchronized(1));
        let write_first = |writer: &mut EventWriter| {
            writer
                .write(&first, 6, EventBinaryInputVariation::Group2Var3)
                .unwrap();
        };

        assert_eq!(
            written(32, write_first),
            &[
                // synchronized CTO header
                51, 1, 0x07, 0x01, 1, 0, 0, 0, 0, 0,
                // g2v3 (count of 1) with relative timestamp of zero
                2, 3, 0x28, 0x01, 0x00, 6, 00, 0x81, 0, 0,
            ]
        );

        let second = BinaryInput::new(false, Flags::ONLINE, Time::synchronized(28));
        assert_eq!(
            written(32, |writer| {
                write_first(writer);
                writer
                    .write(&second, 7, EventBinaryInputVariation::Group2Var3)
                    .unwrap();
            }),
            &[
                // same CTO
                51, 1, 0x07, 0x01, 1, 0, 0, 0, 0, 0, // count updated to 2
                2, 3, 0x28, 0x02, 0x00, 6, 0, 0x81, 0, 0,
                // new index, value, and relative timestamp of 27
                7, 0, 0x01, 27, 0
            ]
        );
    }

    fn write_g2v2(writer: &mut EventWriter, index: u16, time: Time) {
        let value = BinaryInput::new(true, Flags::ONLINE, time);
        writer
            .write(&value, index, EventBinaryInputVariation::Group2Var2)
            .unwrap();
    }

    #[test]
    fn writes_synchronized_events_selected_as_g2v2_in_g2v2() {
        let bytes = written(64, |writer| {
            write_g2v2(writer, 6, Time::synchronized(1));
            write_g2v2(writer, 7, Time::synchronized(2));
        });

        assert_eq!(
            bytes,
            &[
                // g2v2 (count of 2)
                2, 2, 0x28, 0x02, 0x00, // index 6 at 1
                6, 0, 0x81, 1, 0, 0, 0, 0, 0, // index 7 at 2
                7, 0, 0x81, 2, 0, 0, 0, 0, 0,
            ]
        );
    }

    #[test]
    fn writes_unsynchronized_events_selected_as_g2v2_in_g2v3_after_an_unsynchronized_cto() {
        let bytes = written(64, |writer| {
            write_g2v2(writer, 6, Time::unsynchronized(1));
            write_g2v2(writer, 7, Time::unsynchronized(3));
        });

        assert_eq!(
            bytes,
            &[
                // unsynchronized CTO at 1
                51, 2, 0x07, 0x01, 1, 0, 0, 0, 0, 0, // g2v3 (count of 2)
                2, 3, 0x28, 0x02, 0x00, // index 6 at +0
                6, 0, 0x81, 0, 0, // index 7 at +2
                7, 0, 0x81, 2, 0,
            ]
        );
    }

    #[test]
    fn writes_mixed_events_selected_as_g2v2_in_order_of_occurrence() {
        let bytes = written(128, |writer| {
            write_g2v2(writer, 1, Time::synchronized(1));
            write_g2v2(writer, 2, Time::unsynchronized(2));
            write_g2v2(writer, 3, Time::unsynchronized(65538));
            write_g2v2(writer, 4, Time::synchronized(65539));
        });

        assert_eq!(
            bytes,
            &[
                // g2v2 (count of 1), index 1 at 1
                2, 2, 0x28, 0x01, 0x00, 1, 0, 0x81, 1, 0, 0, 0, 0, 0,
                // unsynchronized CTO at 2, g2v3 (count of 1), index 2 at +0
                51, 2, 0x07, 0x01, 2, 0, 0, 0, 0, 0, 2, 3, 0x28, 0x01, 0x00, 2, 0, 0x81, 0, 0,
                // 65536 after the CTO: unsynchronized CTO at 65538, g2v3 (count of 1), index 3 at +0
                51, 2, 0x07, 0x01, 2, 0, 1, 0, 0, 0, 2, 3, 0x28, 0x01, 0x00, 3, 0, 0x81, 0, 0,
                // g2v2 (count of 1), index 4 at 65539
                2, 2, 0x28, 0x01, 0x00, 4, 0, 0x81, 3, 0, 1, 0, 0, 0,
            ]
        );
    }

    fn write_binary(
        writer: &mut EventWriter,
        index: u16,
        time: Option<Time>,
        variation: EventBinaryInputVariation,
    ) {
        let value = BinaryInput {
            value: true,
            flags: Flags::ONLINE,
            time,
        };
        writer.write(&value, index, variation).unwrap();
    }

    #[test]
    fn writes_events_without_time_selected_as_g2v2_in_g2v1() {
        let bytes = written(64, |writer| {
            for (index, time) in [
                (1, Some(Time::synchronized(1))),
                (2, None),
                (3, Some(Time::unsynchronized(2))),
            ] {
                write_binary(writer, index, time, EventBinaryInputVariation::Group2Var2);
            }
        });

        assert_eq!(
            bytes,
            &[
                // g2v2 (count of 1), index 1 at 1
                2, 2, 0x28, 0x01, 0x00, 1, 0, 0x81, 1, 0, 0, 0, 0, 0,
                // g2v1 (count of 1), index 2
                2, 1, 0x28, 0x01, 0x00, 2, 0, 0x81,
                // unsynchronized CTO at 2, g2v3 (count of 1), index 3 at +0
                51, 2, 0x07, 0x01, 2, 0, 0, 0, 0, 0, 2, 3, 0x28, 0x01, 0x00, 3, 0, 0x81, 0, 0,
            ]
        );
    }

    #[test]
    fn writes_events_without_time_selected_as_g2v3_in_g2v1() {
        let bytes = written(64, |writer| {
            for (index, time) in [(1, None), (2, Some(Time::synchronized(5))), (3, None)] {
                write_binary(writer, index, time, EventBinaryInputVariation::Group2Var3);
            }
        });

        assert_eq!(
            bytes,
            &[
                // g2v1 (count of 1), index 1
                2, 1, 0x28, 0x01, 0x00, 1, 0, 0x81,
                // synchronized CTO at 5, g2v3 (count of 1), index 2 at +0
                51, 1, 0x07, 0x01, 5, 0, 0, 0, 0, 0, 2, 3, 0x28, 0x01, 0x00, 2, 0, 0x81, 0, 0,
                // g2v1 (count of 1), index 3
                2, 1, 0x28, 0x01, 0x00, 3, 0, 0x81,
            ]
        );
    }

    #[test]
    fn writes_double_bit_events_without_time_selected_with_time_in_g4v1() {
        for variation in [
            EventDoubleBitBinaryInputVariation::Group4Var2,
            EventDoubleBitBinaryInputVariation::Group4Var3,
        ] {
            let value = DoubleBitBinaryInput {
                value: DoubleBit::DeterminedOn,
                flags: Flags::ONLINE,
                time: None,
            };
            let bytes = written(64, |writer| writer.write(&value, 6, variation).unwrap());

            // g4v1 (count of 1), index 6
            assert_eq!(bytes, &[4, 1, 0x28, 0x01, 0x00, 6, 0, 0x81]);
        }
    }

    #[test]
    fn writes_mixed_events_selected_as_g4v2_in_order_of_occurrence() {
        let bytes = written(64, |writer| {
            for (index, time) in [
                (1, Time::unsynchronized(1)),
                (2, Time::synchronized(2)),
                (3, Time::synchronized(3)),
            ] {
                let value = DoubleBitBinaryInput::new(DoubleBit::DeterminedOn, Flags::ONLINE, time);
                writer
                    .write(
                        &value,
                        index,
                        EventDoubleBitBinaryInputVariation::Group4Var2,
                    )
                    .unwrap();
            }
        });

        assert_eq!(
            bytes,
            &[
                // unsynchronized CTO at 1, g4v3 (count of 1), index 1 at +0
                51, 2, 0x07, 0x01, 1, 0, 0, 0, 0, 0, 4, 3, 0x28, 0x01, 0x00, 1, 0, 0x81, 0, 0,
                // g4v2 (count of 2), index 2 at 2, index 3 at 3
                4, 2, 0x28, 0x02, 0x00, 2, 0, 0x81, 2, 0, 0, 0, 0, 0, 3, 0, 0x81, 3, 0, 0, 0, 0, 0,
            ]
        );
    }
}
