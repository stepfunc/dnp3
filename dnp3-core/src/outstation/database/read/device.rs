// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The objects a READ asks for that the outstation reports from its own state rather than its
//! database: its time (g50v1) and its internal indications (g80v1)
//!
//! They are static objects, so a response carries them after its events and before the static
//! data of the database (IEEE 1815-2012 4.4.2.1, Rule 5). A g80v1 object reports the IIN of the
//! response that carries it, which is final only once the fragment is published: the objects are
//! written with zeros and filled when it is.

use scursor::{WriteCursor, WriteError};

use crate::app::format::write::HeaderWriter;
use crate::app::parse::range::Range;
use crate::app::variations::Group50Var1;
use crate::app::{Iin, Iin2, Timestamp, Variation};
use crate::outstation::database::details::WriteProgress;

/// What a READ header of the outstation's own objects asks for
#[derive(Copy, Clone)]
pub(crate) enum DeviceHeader {
    /// its time (g50v1)
    Time,
    /// IIN bits (g80v1) by index, IIN1.0 being index 0 and IIN2.7 index 15
    Iin(Range),
}

/// The outstation's own objects that a READ asks for: whether it asks for the time, and the IIN
/// bits by index, bit 0 being IIN1.0 and bit 15 IIN2.7
#[derive(Copy, Clone, Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct DeviceRequest {
    time: bool,
    iin: u16,
}

/// The outstation's own objects that the READ being answered asks for and that no fragment of
/// its response has carried yet: its time, if it asks for it and the application has a clock, and
/// the IIN bits by index, as in [`DeviceRequest`]
#[derive(Copy, Clone, Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct DeviceObjects {
    time: Option<Timestamp>,
    iin: u16,
}

/// Where a fragment carries g80v1 objects and the IIN indices they report, to fill from the IIN
/// of the fragment's header when it's published
#[derive(Copy, Clone)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct IinObjects {
    /// position of the first object in the fragment
    at: usize,
    /// the indices, as in [`DeviceRequest`]
    mask: u16,
}

impl DeviceRequest {
    /// Add what `header` asks for, giving IIN2.2 if it names indices that don't exist, which it
    /// reports without them
    ///
    /// The ranges of several headers report their union, and the time is reported once however
    /// many headers ask for it, so a repeat isn't an error.
    pub(crate) fn add(&mut self, header: DeviceHeader) -> Iin2 {
        match header {
            DeviceHeader::Time => {
                self.time = true;
                Iin2::default()
            }
            DeviceHeader::Iin(range) => {
                let (start, stop) = (range.get_start(), range.get_stop());
                self.iin |= iin_indices(start, stop);
                if stop > LAST_IIN_INDEX {
                    Iin2::PARAMETER_ERROR
                } else {
                    Iin2::default()
                }
            }
        }
    }

    /// The objects to write for the request, and their IIN2: `clock` is asked for the time only if
    /// the request names it, and IIN2.1 reports that it has none
    pub(crate) fn objects<C: FnOnce() -> Option<Timestamp>>(
        self,
        clock: C,
    ) -> (DeviceObjects, Iin2) {
        let time = if self.time { clock() } else { None };
        // TB2017-003a 5.1.3.1.1: without a time source the object is unknown
        let iin2 = if self.time && time.is_none() {
            Iin2::OBJECT_UNKNOWN
        } else {
            Iin2::default()
        };
        let objects = DeviceObjects {
            time,
            iin: self.iin,
        };
        (objects, iin2)
    }
}

impl DeviceObjects {
    /// Write the objects whole, the time first and the IIN bits zero, and clear them, or leave
    /// them for the next fragment if they don't fit this one; returns where the IIN objects are,
    /// if it wrote any
    ///
    /// They are at most 58 bytes (the time's 10 and eight g80v1 runs of one bit), which fits any
    /// empty fragment, so they never stop a response from making progress.
    pub(crate) fn write(
        &mut self,
        cursor: &mut WriteCursor,
    ) -> (WriteProgress, Option<IinObjects>) {
        let written = cursor.transaction(|cursor| {
            if let Some(time) = self.time {
                // IEEE 1815-2012 A.23.1.2.3: qualifier 07, quantity 1
                HeaderWriter::new(cursor).write_count_of_one(Group50Var1 { time })?;
            }
            let objects = IinObjects {
                at: cursor.position(),
                mask: self.iin,
            };
            objects.write_runs(cursor, 0)?;
            Ok(objects)
        });
        match written {
            Ok(objects) => {
                *self = Self::default();
                (
                    WriteProgress::Complete,
                    (objects.mask != 0).then_some(objects),
                )
            }
            Err(_) => (WriteProgress::Partial, None),
        }
    }
}

impl IinObjects {
    /// Fill the objects in `fragment`, the bytes they were written into, with the bits of `iin`
    pub(crate) fn fill(self, fragment: &mut [u8], iin: Iin) -> Result<(), WriteError> {
        let mut cursor = WriteCursor::new(fragment);
        cursor.skip(self.at)?;
        self.write_runs(
            &mut cursor,
            u16::from_le_bytes([iin.iin1.value, iin.iin2.value]),
        )
    }

    /// Write a g80v1 object for each run of consecutive indices, in ascending order, with the
    /// bits of `iin`
    fn write_runs(self, cursor: &mut WriteCursor, iin: u16) -> Result<(), WriteError> {
        Runs(self.mask).try_for_each(|run| run.write(cursor, iin))
    }
}

/// The last IIN index: IIN1 and IIN2 have eight bits each
const LAST_IIN_INDEX: u16 = 15;

/// The IIN indices from `start` to `stop` that exist, as in [`DeviceObjects`]
fn iin_indices(start: u16, stop: u16) -> u16 {
    let from_start = u16::MAX.checked_shl(start.into()).unwrap_or(0);
    let after_stop = u16::MAX
        .checked_shl(stop.into())
        .and_then(|bits| bits.checked_shl(1))
        .unwrap_or(0);
    from_start & !after_stop
}

/// The runs of consecutive indices in a mask of IIN indices, in ascending order
struct Runs(u16);

/// Consecutive IIN indices from `start` to `stop`, whose bits in a mask of IIN indices are `bits`
#[derive(Copy, Clone)]
struct Run {
    start: u8,
    stop: u8,
    bits: u16,
}

impl Iterator for Runs {
    type Item = Run;

    fn next(&mut self) -> Option<Run> {
        let start = self.0.trailing_zeros();
        // `None` once the mask is empty, when `start` is 16
        let len = self.0.checked_shr(start)?.trailing_ones();
        let bits = u16::MAX
            .checked_shr(u16::BITS.checked_sub(len)?)?
            .checked_shl(start)?;
        self.0 &= !bits;
        Some(Run {
            start: u8::try_from(start).ok()?,
            stop: u8::try_from(start.checked_add(len)?.checked_sub(1)?).ok()?,
            bits,
        })
    }
}

impl Run {
    /// Write the run as one g80v1 object with a 1-byte start and stop, packed from its first
    /// index in the low bit of its first byte, with the unused bits of the last byte zero
    fn write(self, cursor: &mut WriteCursor, iin: u16) -> Result<(), WriteError> {
        HeaderWriter::new(cursor).write_range_only(
            Variation::Group80Var1,
            self.start,
            self.stop,
        )?;
        let [low, high] = (iin & self.bits)
            .checked_shr(self.start.into())
            .unwrap_or(0)
            .to_le_bytes();
        cursor.write_u8(low)?;
        if self.bits.count_ones() > 8 {
            cursor.write_u8(high)?;
        }
        Ok(())
    }
}
