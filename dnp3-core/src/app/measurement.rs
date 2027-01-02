// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::control::CommandStatus;
use crate::util::Shared;

use crate::app::types::Timestamp;
use crate::app::variations::{
    Group13Var1, Group13Var2, Group34Var1, Group34Var2, Group34Var3, Group43Var1, Group43Var2,
    Group43Var3, Group43Var4, Group43Var5, Group43Var6, Group43Var7, Group43Var8, Group102Var1,
};

/// Enumeration modeling two stable states and an in-transit state
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DoubleBit {
    /// Transitioning between end conditions
    Intermediate,
    /// Determined to be OFF
    DeterminedOff,
    /// Determined to be ON
    DeterminedOn,
    /// Abnormal or custom condition
    Indeterminate,
}

/// A DNP3 time value that may be Synchronized or NotSynchronized
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Time {
    /// The timestamp is UTC synchronized at the remote device
    ///
    /// A master reports every absolute time as synchronized, since most variations can't say
    /// otherwise. Only binary and double-bit input events (g2v2 and g4v2) guarantee it: check
    /// [`HeaderInfo::variation`](crate::master::HeaderInfo::variation) when it matters.
    Synchronized(Timestamp),
    /// The device indicates the timestamp may not be synchronized
    ///
    /// A master reports this only for relative times measured from an unsynchronized base (g51v2).
    Unsynchronized(Timestamp),
}

impl Time {
    /// test if the `Time` is synchronized
    pub fn is_synchronized(&self) -> bool {
        core::matches!(self, Self::Synchronized(_))
    }

    /// create a synchronized `Time` from a u64
    pub fn synchronized(ts: u64) -> Time {
        Self::Synchronized(Timestamp::new(ts))
    }

    /// create an unsynchronized `Time` from a u64
    pub fn unsynchronized(ts: u64) -> Time {
        Self::Unsynchronized(Timestamp::new(ts))
    }
}

/// The quality flags of a measurement
///
/// Some bits mean different things for different measurement types, so some constants share a
/// bit.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Flags {
    /// underlying bitmask
    pub value: u8,
}

impl Flags {
    /// Object value is 'good' / 'valid' / 'nominal'
    pub const ONLINE: Flags = Flags::new(0b0000_0001);
    /// Object value has not been updated since device restart
    pub const RESTART: Flags = Flags::new(0b0000_0010);
    /// Object value represents the last value available before a communication failure occurred
    pub const COMM_LOST: Flags = Flags::new(0b0000_0100);
    /// Object value is overridden in a downstream reporting device
    pub const REMOTE_FORCED: Flags = Flags::new(0b0000_1000);
    /// object value is overridden by the device reporting this flag
    pub const LOCAL_FORCED: Flags = Flags::new(0b0001_0000);
    /// Object value is changing state rapidly (device dependent meaning)
    pub const CHATTER_FILTER: Flags = Flags::new(0b0010_0000);
    /// Object value exceeds the measurement range of the reported variation
    pub const OVER_RANGE: Flags = Flags::new(0b0010_0000);
    /// Obsolete flag applicable only to counter object groups
    pub const ROLL_OVER: Flags = Flags::new(0b0010_0000);
    /// reported counter value cannot be compared against a prior value to obtain the correct count difference
    pub const DISCONTINUITY: Flags = Flags::new(0b0100_0000);
    /// Object value might not have the expected level of accuracy
    pub const REFERENCE_ERR: Flags = Flags::new(0b0100_0000);

    /// Create a `Flags` struct from a `u8` bitmask
    pub const fn new(value: u8) -> Self {
        Self { value }
    }

    /// Return true if all of the flags in 'other' are set in this Flags
    pub fn is_set(&self, other: Flags) -> bool {
        (self.value & other.value) == other.value
    }
}

impl Time {
    /// extract a `Timestamp` from a `Time` discarding synchronization information
    pub fn timestamp(&self) -> Timestamp {
        match self {
            Time::Synchronized(ts) => *ts,
            Time::Unsynchronized(ts) => *ts,
        }
    }
}

/// Measurement type corresponding to groups 1 and 2
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct BinaryInput {
    /// value of the type
    pub value: bool,
    /// associated flags
    pub flags: Flags,
    /// associated time
    pub time: Option<Time>,
}

impl Default for BinaryInput {
    fn default() -> Self {
        Self::new(false, Flags::RESTART, Time::unsynchronized(0))
    }
}

impl BinaryInput {
    /// construct a `BinaryInput` from its fields
    pub const fn new(value: bool, flags: Flags, time: Time) -> Self {
        Self {
            value,
            flags,
            time: Some(time),
        }
    }
}

/// Measurement type corresponding to groups 3 and 4
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct DoubleBitBinaryInput {
    /// value of the type
    pub value: DoubleBit,
    /// associated flags
    pub flags: Flags,
    /// associated time
    pub time: Option<Time>,
}

impl Default for DoubleBitBinaryInput {
    fn default() -> Self {
        Self::new(
            DoubleBit::Indeterminate,
            Flags::RESTART,
            Time::unsynchronized(0),
        )
    }
}

impl DoubleBitBinaryInput {
    /// construct a `DoubleBitBinaryInput` from its fields
    pub const fn new(value: DoubleBit, flags: Flags, time: Time) -> Self {
        Self {
            value,
            flags,
            time: Some(time),
        }
    }
}

/// Measurement type corresponding to groups 10 and 11
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct BinaryOutputStatus {
    /// value of the type
    pub value: bool,
    /// associated flags
    pub flags: Flags,
    /// associated time
    pub time: Option<Time>,
}

impl Default for BinaryOutputStatus {
    fn default() -> Self {
        Self::new(false, Flags::RESTART, Time::unsynchronized(0))
    }
}

impl BinaryOutputStatus {
    /// construct a `BinaryOutputStatus` from its fields
    pub const fn new(value: bool, flags: Flags, time: Time) -> Self {
        Self {
            value,
            flags,
            time: Some(time),
        }
    }
}

/// Measurement type corresponding to groups 20 and 22
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Counter {
    /// value of the type
    pub value: u32,
    /// associated flags
    pub flags: Flags,
    /// associated time
    pub time: Option<Time>,
}

impl Default for Counter {
    fn default() -> Self {
        Self::new(0, Flags::RESTART, Time::unsynchronized(0))
    }
}

impl Counter {
    /// construct a `Counter` from its fields
    pub const fn new(value: u32, flags: Flags, time: Time) -> Self {
        Self {
            value,
            flags,
            time: Some(time),
        }
    }
}

/// Measurement type corresponding to groups 21 and 23
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct FrozenCounter {
    /// value of the type
    pub value: u32,
    /// associated flags
    pub flags: Flags,
    /// associated time
    pub time: Option<Time>,
}

impl Default for FrozenCounter {
    fn default() -> Self {
        Self::new(0, Flags::RESTART, Time::unsynchronized(0))
    }
}

impl FrozenCounter {
    /// construct a `FrozenCounter` from its fields
    pub const fn new(value: u32, flags: Flags, time: Time) -> Self {
        Self {
            value,
            flags,
            time: Some(time),
        }
    }
}

/// Measurement type corresponding to groups 30 and 32
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct AnalogInput {
    /// value of the type
    pub value: f64,
    /// associated flags
    pub flags: Flags,
    /// associated time
    pub time: Option<Time>,
}

impl Default for AnalogInput {
    fn default() -> Self {
        Self::new(0.0, Flags::RESTART, Time::unsynchronized(0))
    }
}

impl AnalogInput {
    /// construct an `AnalogInput` from its fields
    pub const fn new(value: f64, flags: Flags, time: Time) -> Self {
        Self {
            value,
            flags,
            time: Some(time),
        }
    }
}

/// Measurement type corresponding to groups 31 and 33
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct FrozenAnalogInput {
    /// value of the type
    pub value: f64,
    /// associated flags
    pub flags: Flags,
    /// associated time
    pub time: Option<Time>,
}

impl FrozenAnalogInput {
    /// construct a `FrozenAnalogInput` from its fields
    pub const fn new(value: f64, flags: Flags, time: Time) -> Self {
        Self {
            value,
            flags,
            time: Some(time),
        }
    }
}

/// Event an outstation reports when it receives a binary output command (group 13)
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct BinaryOutputCommandEvent {
    /// commanded state of the binary output: true for Latch On / Close, false for Latch Off /
    /// Trip / NULL or unknown
    pub commanded_state: bool,
    /// status from processing the command that triggered this event
    pub status: CommandStatus,
    /// associated time
    pub time: Option<Time>,
}

impl BinaryOutputCommandEvent {
    fn extract_state_and_status(value: u8) -> (bool, CommandStatus) {
        let state = (value & 0b1000_0000) != 0;
        let status = CommandStatus::from(value & 0b0111_1111);
        (state, status)
    }
}

/// An analog output value in one of its encodings
#[derive(Copy, Clone, PartialEq, Debug)]
pub enum AnalogCommandValue {
    /// 16-bit integer
    I16(i16),
    /// 32-bit integer
    I32(i32),
    /// single-precision floating point
    F32(f32),
    /// double-precision floating point
    F64(f64),
}

/// Event an outstation reports when it receives an analog output command (group 43)
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct AnalogOutputCommandEvent {
    /// status from processing the command that triggered this event
    pub status: CommandStatus,
    /// value in the originating analog out
    pub commanded_value: AnalogCommandValue,
    /// associated time
    pub time: Option<Time>,
}

/// Analog input dead-band received from the outstation
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum AnalogInputDeadBand {
    /// Value corresponding to g34v1
    U16(u16),
    /// Value corresponding to g34v2
    U32(u32),
    /// Value corresponding to g34v3
    F32(f32),
}

/// Type corresponding to g102v1
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct UnsignedInteger {
    /// Value of the type
    pub value: u8,
}

impl From<Group34Var1> for AnalogInputDeadBand {
    fn from(value: Group34Var1) -> Self {
        Self::U16(value.value)
    }
}

impl From<Group34Var2> for AnalogInputDeadBand {
    fn from(value: Group34Var2) -> Self {
        AnalogInputDeadBand::U32(value.value)
    }
}

impl From<Group34Var3> for AnalogInputDeadBand {
    fn from(value: Group34Var3) -> Self {
        AnalogInputDeadBand::F32(value.value)
    }
}

impl From<Group13Var1> for BinaryOutputCommandEvent {
    fn from(value: Group13Var1) -> Self {
        let (commanded_state, status) = Self::extract_state_and_status(value.flags);
        Self {
            commanded_state,
            status,
            time: None,
        }
    }
}

impl From<Group13Var2> for BinaryOutputCommandEvent {
    fn from(value: Group13Var2) -> Self {
        let (commanded_state, status) = Self::extract_state_and_status(value.flags);
        Self {
            commanded_state,
            status,
            time: Some(Time::Synchronized(value.time)),
        }
    }
}

impl From<Group43Var1> for AnalogOutputCommandEvent {
    fn from(value: Group43Var1) -> Self {
        Self {
            status: value.status,
            commanded_value: AnalogCommandValue::I32(value.value),
            time: None,
        }
    }
}

impl From<Group43Var2> for AnalogOutputCommandEvent {
    fn from(value: Group43Var2) -> Self {
        Self {
            status: value.status,
            commanded_value: AnalogCommandValue::I16(value.value),
            time: None,
        }
    }
}

impl From<Group43Var3> for AnalogOutputCommandEvent {
    fn from(value: Group43Var3) -> Self {
        Self {
            status: value.status,
            commanded_value: AnalogCommandValue::I32(value.value),
            time: Some(Time::Synchronized(value.time)),
        }
    }
}

impl From<Group43Var4> for AnalogOutputCommandEvent {
    fn from(value: Group43Var4) -> Self {
        Self {
            status: value.status,
            commanded_value: AnalogCommandValue::I16(value.value),
            time: Some(Time::Synchronized(value.time)),
        }
    }
}

impl From<Group43Var5> for AnalogOutputCommandEvent {
    fn from(value: Group43Var5) -> Self {
        Self {
            status: value.status,
            commanded_value: AnalogCommandValue::F32(value.value),
            time: None,
        }
    }
}

impl From<Group43Var6> for AnalogOutputCommandEvent {
    fn from(value: Group43Var6) -> Self {
        Self {
            status: value.status,
            commanded_value: AnalogCommandValue::F64(value.value),
            time: None,
        }
    }
}

impl From<Group43Var7> for AnalogOutputCommandEvent {
    fn from(value: Group43Var7) -> Self {
        Self {
            status: value.status,
            commanded_value: AnalogCommandValue::F32(value.value),
            time: Some(Time::Synchronized(value.time)),
        }
    }
}

impl From<Group43Var8> for AnalogOutputCommandEvent {
    fn from(value: Group43Var8) -> Self {
        Self {
            status: value.status,
            commanded_value: AnalogCommandValue::F64(value.value),
            time: Some(Time::Synchronized(value.time)),
        }
    }
}

impl From<Group102Var1> for UnsignedInteger {
    fn from(obj: Group102Var1) -> Self {
        Self { value: obj.value }
    }
}

impl core::ops::BitOr<Flags> for Flags {
    type Output = Flags;

    fn bitor(self, rhs: Flags) -> Self::Output {
        Flags::new(self.value | rhs.value)
    }
}

impl core::ops::BitOrAssign<Flags> for Flags {
    fn bitor_assign(&mut self, rhs: Flags) {
        self.value |= rhs.value
    }
}

// some crate only helpers
impl Flags {
    /// The state of a binary input or a binary output status, and the high bit of a double-bit
    /// binary input's state
    pub(crate) const STATE: Flags = Flags::new(0b1000_0000);
    /// The low bit of a double-bit binary input's state
    pub(crate) const DOUBLE_BIT_LOW: Flags = Flags::new(0b0100_0000);

    /// Whether the [`Self::STATE`] bit is set
    pub(crate) fn state(self) -> bool {
        self.is_set(Self::STATE)
    }

    /// The state of a double-bit binary input
    pub(crate) fn double_bit_state(self) -> DoubleBit {
        DoubleBit::from(self.state(), self.is_set(Self::DOUBLE_BIT_LOW))
    }
}

/// Writes the names of the set flags, separated by commas
struct FlagList {
    prev: bool,
}

impl FlagList {
    fn push(
        &mut self,
        is_set: bool,
        text: &'static str,
        f: &mut core::fmt::Formatter,
    ) -> core::fmt::Result {
        if is_set {
            if self.prev {
                f.write_str(", ")?;
            }
            self.prev = true;
            f.write_str(text)?;
        }
        Ok(())
    }

    fn push_debug_item<T>(
        &mut self,
        name: &'static str,
        item: T,
        f: &mut core::fmt::Formatter,
    ) -> core::fmt::Result
    where
        T: core::fmt::Debug,
    {
        if self.prev {
            f.write_str(", ")?;
        }
        self.prev = true;
        write!(f, "{name} = {item:?}")
    }
}

/// What bits 5 to 7 of the flags mean, which depends on the measurement type
#[derive(Copy, Clone)]
enum HighFlags {
    /// the names of bits 5, 6 and 7
    Named([&'static str; 3]),
    /// bit 5 is CHATTER_FILTER and bits 6 and 7 are the double-bit state
    ChatterFilterAndState,
}

/// Displays a flags byte and the names of the bits it sets
pub(crate) struct FlagFormatter {
    flags: Flags,
    high: HighFlags,
}

impl FlagFormatter {
    fn named(value: u8, names: [&'static str; 3]) -> Self {
        Self {
            flags: Flags::new(value),
            high: HighFlags::Named(names),
        }
    }

    pub(crate) fn binary(value: u8) -> Self {
        Self::named(value, ["CHATTER_FILTER", "RESERVED(6)", "STATE"])
    }

    pub(crate) fn double_bit_binary(value: u8) -> Self {
        Self {
            flags: Flags::new(value),
            high: HighFlags::ChatterFilterAndState,
        }
    }

    pub(crate) fn binary_output_status(value: u8) -> Self {
        Self::named(value, ["RESERVED(5)", "RESERVED(6)", "STATE"])
    }

    pub(crate) fn counter(value: u8) -> Self {
        Self::named(value, ["ROLLOVER", "DISCONTINUITY", "RESERVED(7)"])
    }

    pub(crate) fn analog(value: u8) -> Self {
        Self::named(value, ["OVER_RANGE", "REFERENCE_ERR", "RESERVED(7)"])
    }
}

impl core::fmt::Display for FlagFormatter {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let flags = self.flags;
        write!(f, "0x{:02X} [", flags.value)?;
        let mut list = FlagList { prev: false };
        list.push(flags.is_set(Flags::ONLINE), "ONLINE", f)?;
        list.push(flags.is_set(Flags::RESTART), "RESTART", f)?;
        list.push(flags.is_set(Flags::COMM_LOST), "COMM_LOST", f)?;
        list.push(flags.is_set(Flags::REMOTE_FORCED), "REMOTE_FORCED", f)?;
        list.push(flags.is_set(Flags::LOCAL_FORCED), "LOCAL_FORCED", f)?;
        match self.high {
            HighFlags::Named(names) => {
                for (bit, name) in (5..8).zip(names) {
                    list.push(flags.value & (1 << bit) != 0, name, f)?;
                }
            }
            HighFlags::ChatterFilterAndState => {
                list.push(flags.is_set(Flags::CHATTER_FILTER), "CHATTER_FILTER", f)?;
                list.push_debug_item("state", flags.double_bit_state(), f)?;
            }
        }
        f.write_str("]")
    }
}

/// Measurement type corresponding to groups 40 and 42
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct AnalogOutputStatus {
    /// value of the type
    pub value: f64,
    /// associated flags
    pub flags: Flags,
    /// associated time
    pub time: Option<Time>,
}

impl Default for AnalogOutputStatus {
    fn default() -> Self {
        Self::new(0.0, Flags::RESTART, Time::unsynchronized(0))
    }
}

impl AnalogOutputStatus {
    /// construct an `AnalogOutputStatus` from its fields
    pub const fn new(value: f64, flags: Flags, time: Time) -> Self {
        Self {
            value,
            flags,
            time: Some(time),
        }
    }
}

/// Octet string point type corresponding to groups 110 and 111: up to 255 bytes
///
/// The default value is `[0x00]`. [`OctetString::new`] accepts an empty string, but the standard
/// prohibits them, and this library rejects a received one unless `parse_zero_length_strings` is
/// set.
///
/// Creating one allocates memory for its bytes, which its clones share: the outstation's database and
/// its buffered events hold clones.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OctetString {
    /// at most 255 bytes
    value: Shared<[u8]>,
}

impl Default for OctetString {
    /// A single zero byte
    fn default() -> Self {
        Self { value: [0].into() }
    }
}

impl OctetString {
    /// Creates an octet string from `value`, which can be at most 255 bytes long
    pub fn new(value: &[u8]) -> Result<Self, OctetStringLengthError> {
        if value.len() > u8::MAX.into() {
            return Err(OctetStringLengthError { len: value.len() });
        }
        Ok(Self {
            value: value.into(),
        })
    }

    /// Returns the value of the octet string
    pub fn value(&self) -> &[u8] {
        &self.value
    }

    /// Returns the length of the octet string
    pub fn len(&self) -> u8 {
        // the constructor admits no more than this maximum
        u8::try_from(self.value.len()).unwrap_or(u8::MAX)
    }

    /// True if the octet string is empty
    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }
}

/// Error returned when creating an octet string longer than 255 bytes
#[derive(Debug, Copy, Clone, PartialEq, Eq, thiserror::Error)]
#[error("octet string length {len} exceeds the maximum of 255 bytes")]
pub struct OctetStringLengthError {
    len: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn octet_string_methods() {
        let octet_string = OctetString::new(&[0, 1, 2, 3, 4]).unwrap();
        assert_eq!(5, octet_string.len());
        assert_eq!(&[0, 1, 2, 3, 4], octet_string.value());
    }

    #[test]
    fn allows_creating_zero_length_octet_string() {
        OctetString::new(&[]).unwrap();
    }

    #[test]
    fn new_octet_string_greater_size() {
        assert_eq!(
            Err(OctetStringLengthError { len: 256 }),
            OctetString::new(&[0; 256])
        );
    }

    #[test]
    fn octet_string_default_value() {
        assert_eq!(&[0x00], OctetString::default().value());
    }

    #[test]
    fn flag_bit_or_works() {
        let flags = Flags::ONLINE | Flags::LOCAL_FORCED;
        assert_eq!(flags.value, 0b0001_0001);
    }

    #[test]
    fn flag_bit_or_assign_works() {
        let mut flags = Flags::ONLINE;
        flags |= Flags::LOCAL_FORCED;
        assert_eq!(flags.value, 0b0001_0001);
    }

    #[test]
    fn each_flag_family_names_its_bits_in_the_decoded_log() {
        use crate::app::variations::{
            Group1Var2, Group3Var2, Group10Var2, Group20Var1, Group30Var1,
        };

        let cases = [
            (Group1Var2 { flags: 0 }.to_string(), "flags: 0x00 []"),
            (
                Group1Var2 { flags: 0xFF }.to_string(),
                "flags: 0xFF [ONLINE, RESTART, COMM_LOST, REMOTE_FORCED, LOCAL_FORCED, CHATTER_FILTER, RESERVED(6), STATE]",
            ),
            (
                Group3Var2 { flags: 0 }.to_string(),
                "flags: 0x00 [state = Intermediate]",
            ),
            (
                Group3Var2 { flags: 0xFF }.to_string(),
                "flags: 0xFF [ONLINE, RESTART, COMM_LOST, REMOTE_FORCED, LOCAL_FORCED, CHATTER_FILTER, state = Indeterminate]",
            ),
            (Group10Var2 { flags: 0 }.to_string(), "flags: 0x00 []"),
            (
                Group10Var2 { flags: 0xFF }.to_string(),
                "flags: 0xFF [ONLINE, RESTART, COMM_LOST, REMOTE_FORCED, LOCAL_FORCED, RESERVED(5), RESERVED(6), STATE]",
            ),
            (
                Group20Var1 { flags: 0, value: 7 }.to_string(),
                "flags: 0x00 [] value: 7",
            ),
            (
                Group20Var1 {
                    flags: 0xFF,
                    value: 7,
                }
                .to_string(),
                "flags: 0xFF [ONLINE, RESTART, COMM_LOST, REMOTE_FORCED, LOCAL_FORCED, ROLLOVER, DISCONTINUITY, RESERVED(7)] value: 7",
            ),
            (
                Group30Var1 {
                    flags: 0,
                    value: -3,
                }
                .to_string(),
                "flags: 0x00 [] value: -3",
            ),
            (
                Group30Var1 {
                    flags: 0xFF,
                    value: -3,
                }
                .to_string(),
                "flags: 0xFF [ONLINE, RESTART, COMM_LOST, REMOTE_FORCED, LOCAL_FORCED, OVER_RANGE, REFERENCE_ERR, RESERVED(7)] value: -3",
            ),
        ];

        for (actual, expected) in cases {
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn formats_binary_flags() {
        assert_eq!(format!("{}", FlagFormatter::binary(0)), "0x00 []");
        assert_eq!(
            format!("{}", FlagFormatter::binary(0b1100_0001)),
            "0xC1 [ONLINE, RESERVED(6), STATE]"
        );
    }

    #[test]
    fn formats_double_flags() {
        assert_eq!(
            format!("{}", FlagFormatter::double_bit_binary(0)),
            "0x00 [state = Intermediate]"
        );
        assert_eq!(
            format!("{}", FlagFormatter::double_bit_binary(0b1100_0001)),
            "0xC1 [ONLINE, state = Indeterminate]"
        );
    }
}
