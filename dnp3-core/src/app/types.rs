// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::time::Duration;

use crate::app::QualifierCode;
use crate::app::measurement::DoubleBit;
use crate::app::variations::Variation;

use scursor::{WriteCursor, WriteError};

/// Wrapper around a u64 count of milliseconds since Unix epoch UTC
#[derive(Copy, Clone, PartialEq, Eq)]
pub struct Timestamp {
    // The 48 bits in wire order, least significant byte first. Bytes need no alignment, so
    // `Option<Time>` is 7 bytes. With a `u64` it's 16 on most targets, in every point and event.
    bytes: [u8; 6],
}

impl Timestamp {
    /// Maximum allowed DNP3 timestamp value (48-bits)
    pub const MAX_VALUE: u64 = 0x0000_FFFF_FFFF_FFFF;

    /// Create a timestamp from a count of milliseconds since epoch
    pub const fn new(value: u64) -> Self {
        let [a, b, c, d, e, f, _, _] = value.to_le_bytes();
        Self {
            bytes: [a, b, c, d, e, f],
        }
    }

    /// Timestamp value of zero corresponding to the epoch
    pub const fn zero() -> Self {
        Self::new(0)
    }

    /// Maximum valid timestamp
    pub fn max() -> Self {
        Self::new(Self::MAX_VALUE)
    }

    /// Attempt to create a Timestamp from a SystemTime: `None` before the epoch, or past
    /// [`Timestamp::MAX_VALUE`] milliseconds after it
    #[cfg(feature = "std")]
    #[cfg_attr(docsrs, doc(cfg(feature = "std")))]
    pub fn try_from_system_time(system_time: std::time::SystemTime) -> Option<Timestamp> {
        let millis = system_time
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .ok()?
            .as_millis();
        let millis = u64::try_from(millis)
            .ok()
            .filter(|millis| *millis <= Self::MAX_VALUE)?;
        Some(Timestamp::new(millis))
    }

    /// Retrieve the raw u64 value
    pub fn raw_value(&self) -> u64 {
        let [a, b, c, d, e, f] = self.bytes;
        u64::from_le_bytes([a, b, c, d, e, f, 0, 0])
    }

    pub(crate) fn write(self, cursor: &mut WriteCursor) -> Result<(), WriteError> {
        cursor.write_bytes(&self.bytes)
    }

    pub(crate) fn read(cursor: &mut scursor::ReadCursor) -> Result<Self, scursor::ReadError> {
        Ok(Self {
            bytes: cursor.read_array()?,
        })
    }

    pub(crate) fn checked_add(self, x: Duration) -> Option<Timestamp> {
        let millis: u64 = x.as_millis().try_into().ok()?;
        let value = self.raw_value().checked_add(millis)?;
        (value <= Self::MAX_VALUE).then_some(Timestamp::new(value))
    }
}

impl core::fmt::Debug for Timestamp {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Timestamp")
            .field("value", &self.raw_value())
            .finish()
    }
}

impl core::fmt::Display for Timestamp {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        crate::util::rfc3339::format_utc_millis(self.raw_value(), f)
    }
}

pub(crate) struct BitPair {
    pub(crate) high: bool,
    pub(crate) low: bool,
}

impl BitPair {
    pub(crate) fn new(high: bool, low: bool) -> Self {
        Self { high, low }
    }
}

impl DoubleBit {
    pub(crate) fn from(high: bool, low: bool) -> Self {
        match (high, low) {
            (false, false) => DoubleBit::Intermediate,
            (false, true) => DoubleBit::DeterminedOff,
            (true, false) => DoubleBit::DeterminedOn,
            (true, true) => DoubleBit::Indeterminate,
        }
    }

    pub(crate) fn to_bit_pair(self) -> BitPair {
        match self {
            DoubleBit::Intermediate => BitPair::new(false, false),
            DoubleBit::DeterminedOff => BitPair::new(false, true),
            DoubleBit::DeterminedOn => BitPair::new(true, false),
            DoubleBit::Indeterminate => BitPair::new(true, true),
        }
    }

    pub(crate) fn to_byte(self) -> u8 {
        match self {
            DoubleBit::Intermediate => 0b00,
            DoubleBit::DeterminedOff => 0b01,
            DoubleBit::DeterminedOn => 0b10,
            DoubleBit::Indeterminate => 0b11,
        }
    }
}

impl core::fmt::Display for DoubleBit {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl core::fmt::Display for Variation {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let (g, v) = self.to_group_and_var();
        write!(f, "g{g}v{v}")
    }
}

impl QualifierCode {
    pub(crate) fn description(self) -> &'static str {
        match self {
            QualifierCode::AllObjects => "all objects",
            QualifierCode::Range8 => "1-byte start/stop",
            QualifierCode::Range16 => "2-byte start/stop",
            QualifierCode::Count8 => "1-byte count of objects",
            QualifierCode::Count16 => "2-byte count of objects",
            QualifierCode::CountAndPrefix8 => "1-byte count and prefix",
            QualifierCode::CountAndPrefix16 => "2-byte count and prefix",
            QualifierCode::FreeFormat16 => "2-byte free format",
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    // catches a conversion that masks a time past the 48-bit maximum, which it would report as a
    // time near the epoch
    #[cfg(feature = "std")]
    #[test]
    fn a_system_time_past_the_maximum_has_no_timestamp() {
        use std::time::{Duration, SystemTime};
        let at = |millis| SystemTime::UNIX_EPOCH + Duration::from_millis(millis);
        assert_eq!(
            Timestamp::try_from_system_time(at(Timestamp::MAX_VALUE)),
            Some(Timestamp::max())
        );
        assert_eq!(
            Timestamp::try_from_system_time(at(Timestamp::MAX_VALUE.checked_add(1).unwrap())),
            None
        );
    }

    #[test]
    fn timestamp_display_formats_bounds_and_masks_to_48_bits() {
        assert_eq!(format!("{}", Timestamp::zero()), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            format!("{}", Timestamp::max()),
            "+10889-08-02T05:31:50.655Z"
        );
        assert_eq!(
            format!("{}", Timestamp::new(u64::MAX)),
            "+10889-08-02T05:31:50.655Z"
        );
    }
}
