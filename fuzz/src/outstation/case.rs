// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The input of `outstation_ops`: the channel's configuration and the operations run on it,
//! decoded from the fuzzer's bytes

use arbitrary::Arbitrary;
use dnp3_core::app::BufferSize;

use super::attrs::address;
use crate::wire::{DIR, FCB, FCV, MASTER_USER_DATA, ONE_VALUE_OVERHEAD, PRM};

/// The configured master
pub(crate) const MASTER: u16 = 1;
/// A master the outstations aren't configured for
pub(crate) const OTHER_MASTER: u16 = 7;
/// The outstations of the channel
pub(crate) const STATIONS: [u16; 2] = [1024, 1025];
/// The self address, which an outstation answers if configured to
pub(crate) const SELF_ADDRESS: u16 = 0xFFFC;
/// The lowest of the three broadcast addresses
pub(crate) const BROADCAST: u16 = 0xFFFD;

/// The longest value of a device attribute the harness writes or defines: one that a READ can
/// return in an empty fragment of the smallest response buffer, since an attribute that never
/// fits one could never be read, which is the application's to avoid
pub(crate) const MAX_ATTR_VALUE: usize = BufferSize::<249>::MIN - ONE_VALUE_OVERHEAD;

/// A channel of two outstations, and what happens to it
#[derive(Arbitrary, Debug)]
pub struct Case {
    pub(crate) channel: ChannelCase,
    pub(crate) application: ApplicationCase,
    pub(crate) ops: Vec<Op>,
}

/// How the channel and both its outstations are configured
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) struct ChannelCase {
    pub(crate) unsolicited: bool,
    /// the unsolicited hold in milliseconds, and the event count that ends it early, unless 0
    pub(crate) hold: Option<(u16, u8)>,
    pub(crate) broadcast: bool,
    pub(crate) any_master: bool,
    pub(crate) self_address: bool,
    pub(crate) solicited_buffer: BufferCase,
    pub(crate) unsolicited_buffer: BufferCase,
    /// the channel's buffer for the requests it receives
    pub(crate) rx_buffer: BufferCase,
    /// whether the points of each type have consecutive indices, rather than spread apart
    pub(crate) contiguous: bool,
    /// whether the binary, double-bit and output status points start online, so their values
    /// are reported packed, rather than with the flags of a restart
    pub(crate) online: bool,
    /// the variations and dead-bands of the points
    pub(crate) points: PointsCase,
    /// the events classes 1, 2 and 3 buffer
    pub(crate) max_events: [u8; 3],
    /// the point types whose reporting in class 0 is the opposite of the default, a bit for each
    pub(crate) class_zero_toggled: u8,
    /// how many object headers a READ may select beyond the minimum
    pub(crate) extra_read_selection: u8,
    pub(crate) max_controls: Option<u8>,
    /// the most object headers of a request other than a READ, or the default
    pub(crate) max_non_read_headers: Option<u8>,
    pub(crate) max_unsolicited_retries: Option<u8>,
    /// how long to wait after a failed unsolicited series, in tenths of a second after the first
    pub(crate) unsolicited_retry_delay: u8,
    /// how long to wait for a confirm, in tenths of a second after the first
    pub(crate) confirm_timeout: u8,
    /// how long a selection lasts, in milliseconds
    pub(crate) select_timeout: u16,
    /// the most bytes the channel reads at once, or as many as it has space for if 0
    pub(crate) read_chunk: u8,
    /// whether a malformed frame ends the session, rather than being skipped
    pub(crate) close_on_error: bool,
}

/// The size of a buffer
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum BufferCase {
    /// the smallest there is
    Min,
    Default,
    /// this many bytes beyond the smallest
    Larger(u16),
}

/// How the outstations' application answers
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) struct ApplicationCase {
    pub(crate) controls_succeed: bool,
    /// what time writes and freezes return
    pub(crate) result: Answer,
    /// whether it restarts when asked to
    pub(crate) restarts: bool,
    pub(crate) write_dead_bands: bool,
    pub(crate) assign_class: bool,
    /// whether it accepts the writes of device attributes the database lets through
    pub(crate) accept_attr_writes: bool,
    pub(crate) iin: ApplicationIinCase,
    /// whether each outstation's application leaves the IIN bits, time writes, restarts,
    /// freezes, controls, dead-band and class assignments and attribute writes to the trait's
    /// defaults, which refuse them all
    pub(crate) defaults: [bool; 2],
}

/// How the points of each type are configured: the static and event variations they're reported
/// with by default, from a first one with a stride from each point to the next, and a dead-band,
/// which every other point has
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) struct PointsCase {
    pub(crate) binary: VariationsCase,
    pub(crate) double_bit: VariationsCase,
    pub(crate) binary_output: VariationsCase,
    pub(crate) counter: VariationsCase,
    pub(crate) frozen_counter: VariationsCase,
    pub(crate) analog: VariationsCase,
    pub(crate) analog_output: VariationsCase,
    pub(crate) counter_dead_band: u32,
    pub(crate) frozen_counter_dead_band: u32,
    /// replaced by 0 if it's negative or NaN, which isn't a dead-band
    pub(crate) analog_dead_band: f64,
    /// replaced by 0 if it's negative or NaN, which isn't a dead-band
    pub(crate) analog_output_dead_band: f64,
}

/// The default variations of the points of a type: the first point's, and how many variations
/// on each point's is from the last one's
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) struct VariationsCase {
    pub(crate) first_static: u8,
    pub(crate) first_event: u8,
    pub(crate) stride: u8,
}

/// What the application answers a time write or a freeze with
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum Answer {
    Success,
    ParameterError,
    NotSupported,
}

/// The IIN bits the application sets, fixed for the whole case
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) struct ApplicationIinCase {
    pub(crate) need_time: bool,
    pub(crate) local_control: bool,
    pub(crate) device_trouble: bool,
    pub(crate) config_corrupt: bool,
}

/// One thing that happens to the channel
#[derive(Arbitrary, Debug)]
pub(crate) enum Op {
    /// A well-framed request with fuzzed control bits, sequence, function and headers
    Request(Request),
    /// A request with one of the functions the outstation implements and the next sequence
    Known {
        to: To,
        function: KnownFunction,
        headers: Vec<Header>,
    },
    /// The frames last sent again, byte for byte
    Repeat,
    /// The objects of the last request again, with another function and the next sequence, as
    /// an OPERATE follows its SELECT
    Again { function: KnownFunction },
    /// A confirm of the last response of a kind a station sent, or with another sequence
    Confirm {
        station: Station,
        unsolicited: bool,
        other_seq: Option<u8>,
    },
    /// Bytes straight into the channel's read
    Bytes(Vec<u8>),
    /// A frame with any control field, which may carry a request in a single segment
    LinkFrame {
        control: LinkControl,
        to: To,
        from: Source,
        request: Option<(KnownFunction, Vec<Header>)>,
    },
    /// One frame of user data, with a fuzzed transport header
    Segment(SegmentCase),
    /// The frames last sent again, with one of them corrupted
    Corrupt { frame: u8, at: u8, how: Corruption },
    /// Time passes, the channel running at each deadline it reports on the way
    Advance { seconds: u8, millis: u16 },
    /// Points of the databases change, all before the channel runs, so its responses can carry
    /// the events of several
    Update(Vec<PointUpdate>),
    /// Points of one type of a station change to one value, from the one at `first` on, all
    /// before the channel runs, as a scan of the field would change them
    Scan {
        station: Station,
        first: u8,
        count: u8,
        value: Value,
        how: How,
    },
    /// A point of a station's database is added, with the class and configuration of the points
    /// at its index, or removed
    Point {
        station: Station,
        point_type: PointType,
        index: u8,
        add: bool,
    },
    /// A device attribute of a station's database is defined: one the outstations define, or
    /// one of a few more, with a value of any type
    DefineAttr {
        station: Station,
        which: u8,
        writable: bool,
        value: AttrDefinition,
    },
    /// The session ends and a new one begins, with the configured master or another one
    NewSession { other_master: bool },
}

/// A new value of the point of a station at an index
#[derive(Arbitrary, Debug)]
pub(crate) struct PointUpdate {
    pub(crate) station: Station,
    pub(crate) index: u8,
    pub(crate) value: Value,
    pub(crate) how: How,
}

/// A new value of a point. Its flags are ONLINE alone if they're `None`, which the static
/// variations without flags need, as they're otherwise sent with flags
#[derive(Arbitrary, Debug)]
pub(crate) enum Value {
    Binary {
        value: bool,
        flags: Option<u8>,
    },
    /// the two bits of the state
    DoubleBit {
        state: u8,
        flags: Option<u8>,
    },
    BinaryOutput {
        value: bool,
        flags: Option<u8>,
    },
    Counter {
        value: u32,
        flags: Option<u8>,
    },
    FrozenCounter {
        value: u32,
        flags: Option<u8>,
    },
    Analog {
        value: f64,
        flags: Option<u8>,
    },
    AnalogOutput {
        value: f64,
        flags: Option<u8>,
    },
    OctetString(Vec<u8>),
    /// new flags, the value kept, of a point of any type but an octet string, which has none
    Flags {
        point_type: PointType,
        flags: Option<u8>,
    },
}

/// How a point is updated: the time of its new value, and what the update does with it
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) struct How {
    pub(crate) time: TimeCase,
    pub(crate) event: EventModeCase,
    /// whether the current value is left as it is, so only an event can change
    pub(crate) keep_static: bool,
}

/// The time of a new value
#[derive(Arbitrary, Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) enum TimeCase {
    Synchronized,
    Unsynchronized,
    None,
}

/// Whether an update creates an event
#[derive(Arbitrary, Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) enum EventModeCase {
    /// if the value changed, as the point's type and dead-band say
    Detect,
    /// always, if the point has a class
    Force,
    /// never
    Suppress,
}

/// The types of points, and how far apart the indices of each type's points are unless a case
/// puts them next to each other, so they differ in which indices exist and which classes they
/// have
#[derive(Arbitrary, Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub(crate) enum PointType {
    Binary = 3,
    DoubleBit = 5,
    BinaryOutput = 4,
    Counter = 2,
    FrozenCounter = 6,
    Analog = 1,
    AnalogOutput = 7,
    OctetString = 8,
}

/// The value a device attribute is defined with, whose type may not be the one the standard
/// gives it
#[derive(Arbitrary, Debug)]
pub(crate) enum AttrDefinition {
    VisibleString(String),
    UnsignedInt(u32),
    SignedInt(i32),
    Float32(f32),
    Float64(f64),
    OctetString(Vec<u8>),
    BitString(Vec<u8>),
    Time(u64),
}

/// A request whose control field and function are fuzzed: it's framed correctly, but may not be
/// a valid request
#[derive(Arbitrary, Debug)]
pub(crate) struct Request {
    pub(crate) to: To,
    pub(crate) from_other_master: bool,
    /// added to the last sequence the harness used
    pub(crate) seq_offset: u8,
    pub(crate) clear_fir: bool,
    pub(crate) clear_fin: bool,
    pub(crate) set_con: bool,
    pub(crate) set_uns: bool,
    pub(crate) function: u8,
    pub(crate) headers: Vec<Header>,
}

/// The control field of a frame from a master
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum LinkControl {
    ResetLinkStates,
    TestLinkStates {
        fcb: bool,
    },
    ConfirmedUserData {
        fcb: bool,
    },
    UnconfirmedUserData,
    RequestLinkStatus,
    /// any control field at all
    Raw(u8),
}

/// The source of a frame
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum Source {
    /// the session's master
    Master,
    /// a master the outstations aren't configured for
    OtherMaster,
    Address(u16),
}

/// One segment of user data from a master
#[derive(Arbitrary, Debug)]
pub(crate) struct SegmentCase {
    pub(crate) to: To,
    pub(crate) from: Source,
    pub(crate) fir: bool,
    pub(crate) fin: bool,
    pub(crate) seq: SegmentSeq,
    pub(crate) data: SegmentData,
}

/// The transport sequence of a segment
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum SegmentSeq {
    /// the one after the last segment sent
    Next,
    /// the last segment's again
    Same,
    Other(u8),
}

/// What a segment carries
#[derive(Arbitrary, Debug)]
pub(crate) enum SegmentData {
    /// the start of a request with the next sequence
    Request {
        function: KnownFunction,
        headers: Vec<Header>,
    },
    Raw(Vec<u8>),
}

/// How a frame is corrupted
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum Corruption {
    /// a byte's bits flipped, with this mask unless it's 0
    Flip(u8),
    /// a byte taken out, with a zero added at the end to keep the frame's length
    Shift,
}

#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum Station {
    First,
    Second,
}

/// Where a request goes
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum To {
    Station(Station),
    SelfAddress,
    /// one of the three broadcast addresses
    Broadcast(u8),
    Other(u16),
}

/// The request functions the outstation implements
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum KnownFunction {
    Read,
    Write,
    Select,
    Operate,
    DirectOperate,
    DirectOperateNoResponse,
    ImmediateFreeze,
    ImmediateFreezeNoResponse,
    FreezeClear,
    FreezeClearNoResponse,
    FreezeAtTime,
    FreezeAtTimeNoResponse,
    ColdRestart,
    WarmRestart,
    EnableUnsolicited,
    DisableUnsolicited,
    AssignClass,
    DelayMeasure,
    RecordCurrentTime,
}

/// An object header, well-formed unless it's [`Header::Raw`]
#[derive(Arbitrary, Debug)]
pub(crate) enum Header {
    /// a group and variation, all points (qualifier 0x06)
    All(u8, u8),
    /// one of the class data objects, all points
    Class(u8),
    /// one of the class data objects, with a one-byte count (qualifier 0x07)
    ClassCount(u8, u8),
    /// a group and variation with a one-byte start and stop (qualifier 0x00)
    Range8(u8, u8, u8, u8),
    /// a group and variation with a two-byte start and stop (qualifier 0x01)
    Range16(u8, u8, u16, u16),
    /// a CROB (g12v1) with a one-byte index prefix, or with a two-byte one if `wide`
    Crob {
        index: u8,
        code: u8,
        count: u8,
        on: u32,
        off: u32,
        status: u8,
        wide: bool,
    },
    /// an analog output (g41v1 to v4)
    AnalogOutput {
        index: u8,
        value: AnalogOutputValue,
        status: u8,
    },
    /// an absolute time (g50v1)
    Time(u64),
    /// a time and an interval (g50v2), which a FREEZE_AT_TIME begins with
    TimeAndInterval(u64, u32),
    /// the restart IIN bit (g80v1, index 7)
    ClearRestart(bool),
    /// a 16-bit analog input dead-band (g34v1)
    DeadBand(u8, u16),
    /// a device attribute (group 0) to read
    AttrRead(Attr),
    /// a device attribute (group 0) to write
    AttrWrite(Attr, AttrValueCase),
    Raw(Vec<u8>),
}

/// The value of an analog output, whose type gives the variation
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum AnalogOutputValue {
    I32(i32),
    I16(i16),
    F32(f32),
    F64(f64),
}

/// A device attribute: one the outstations define or may define, or any set and variation
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum Attr {
    Defined(u8),
    Any { set: u8, variation: u8 },
}

/// The value of a device attribute, whose type is the first byte of its encoding
#[derive(Arbitrary, Debug)]
pub(crate) enum AttrValueCase {
    VisibleString(String),
    UnsignedInt(u32),
    SignedInt(i32),
    Float32(f32),
    Float64(f64),
    OctetString(Vec<u8>),
    BitString(Vec<u8>),
    Time(u64),
    /// any type code, length and bytes
    Other(u8, Vec<u8>),
}

impl Station {
    pub(crate) fn index(self) -> usize {
        match self {
            Self::First => 0,
            Self::Second => 1,
        }
    }
}

impl To {
    pub(crate) fn address(self) -> u16 {
        match self {
            Self::Station(station) => STATIONS[station.index()],
            Self::SelfAddress => SELF_ADDRESS,
            Self::Broadcast(which) => BROADCAST + u16::from(which % 3),
            Self::Other(address) => address,
        }
    }
}

impl KnownFunction {
    /// Whether `code` is the code of one of these functions
    pub(crate) fn is_known(code: u8) -> bool {
        matches!(code, 1..=14 | 20..=24)
    }

    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Read => 1,
            Self::Write => 2,
            Self::Select => 3,
            Self::Operate => 4,
            Self::DirectOperate => 5,
            Self::DirectOperateNoResponse => 6,
            Self::ImmediateFreeze => 7,
            Self::ImmediateFreezeNoResponse => 8,
            Self::FreezeClear => 9,
            Self::FreezeClearNoResponse => 10,
            Self::FreezeAtTime => 11,
            Self::FreezeAtTimeNoResponse => 12,
            Self::ColdRestart => 13,
            Self::WarmRestart => 14,
            Self::EnableUnsolicited => 20,
            Self::DisableUnsolicited => 21,
            Self::AssignClass => 22,
            Self::DelayMeasure => 23,
            Self::RecordCurrentTime => 24,
        }
    }
}

impl Header {
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::All(group, variation) => out.extend_from_slice(&[*group, *variation, 0x06]),
            Self::Class(class) => out.extend_from_slice(&[60, class % 4 + 1, 0x06]),
            Self::ClassCount(class, count) => {
                out.extend_from_slice(&[60, class % 4 + 1, 0x07, *count]);
            }
            Self::Range8(group, variation, start, stop) => {
                out.extend_from_slice(&[*group, *variation, 0x00, *start, *stop]);
            }
            Self::Range16(group, variation, start, stop) => {
                out.extend_from_slice(&[*group, *variation, 0x01]);
                out.extend_from_slice(&start.to_le_bytes());
                out.extend_from_slice(&stop.to_le_bytes());
            }
            Self::Crob {
                index,
                code,
                count,
                on,
                off,
                status,
                wide,
            } => {
                if *wide {
                    out.extend_from_slice(&[12, 1, 0x28, 1, 0, *index, 0]);
                } else {
                    out.extend_from_slice(&[12, 1, 0x17, 1, *index]);
                }
                out.extend_from_slice(&[*code, *count]);
                out.extend_from_slice(&on.to_le_bytes());
                out.extend_from_slice(&off.to_le_bytes());
                out.push(*status);
            }
            Self::AnalogOutput {
                index,
                value,
                status,
            } => {
                let (variation, bytes) = match value {
                    AnalogOutputValue::I32(x) => (1, x.to_le_bytes().to_vec()),
                    AnalogOutputValue::I16(x) => (2, x.to_le_bytes().to_vec()),
                    AnalogOutputValue::F32(x) => (3, x.to_le_bytes().to_vec()),
                    AnalogOutputValue::F64(x) => (4, x.to_le_bytes().to_vec()),
                };
                out.extend_from_slice(&[41, variation, 0x17, 1, *index]);
                out.extend_from_slice(&bytes);
                out.push(*status);
            }
            Self::Time(millis) => {
                out.extend_from_slice(&[50, 1, 0x07, 1]);
                out.extend_from_slice(&millis.to_le_bytes()[..6]);
            }
            Self::TimeAndInterval(millis, interval) => {
                out.extend_from_slice(&[50, 2, 0x07, 1]);
                out.extend_from_slice(&millis.to_le_bytes()[..6]);
                out.extend_from_slice(&interval.to_le_bytes());
            }
            Self::ClearRestart(value) => {
                out.extend_from_slice(&[80, 1, 0x00, 7, 7, u8::from(*value)]);
            }
            Self::DeadBand(index, value) => {
                out.extend_from_slice(&[34, 1, 0x17, 1, *index]);
                out.extend_from_slice(&value.to_le_bytes());
            }
            Self::AttrRead(attr) => {
                let (set, variation) = attr.address();
                out.extend_from_slice(&[0, variation, 0x00, set, set]);
            }
            Self::AttrWrite(attr, value) => {
                let (set, variation) = attr.address();
                out.extend_from_slice(&[0, variation, 0x00, set, set]);
                value.encode(out);
            }
            Self::Raw(bytes) => out.extend_from_slice(bytes),
        }
    }
}

impl Attr {
    /// The set and variation
    pub(crate) fn address(self) -> (u8, u8) {
        match self {
            Self::Defined(which) => address(which),
            Self::Any { set, variation } => (set, variation),
        }
    }
}

impl AttrValueCase {
    fn encode(&self, out: &mut Vec<u8>) {
        let (code, bytes): (u8, &[u8]) = match self {
            Self::VisibleString(x) => (1, x.as_bytes()),
            Self::UnsignedInt(x) => (2, &x.to_le_bytes()),
            Self::SignedInt(x) => (3, &x.to_le_bytes()),
            Self::Float32(x) => (4, &x.to_le_bytes()),
            Self::Float64(x) => (4, &x.to_le_bytes()),
            Self::OctetString(x) => (5, x),
            Self::BitString(x) => (6, x),
            Self::Time(x) => (7, &x.to_le_bytes()[..6]),
            Self::Other(code, x) => (*code, x),
        };
        let bytes = &bytes[..bytes.len().min(MAX_ATTR_VALUE)];
        out.push(code);
        out.push(u8::try_from(bytes.len()).expect("a length that fits a byte"));
        out.extend_from_slice(bytes);
    }
}

impl PointType {
    /// How far apart the indices of this type's points are: 1 if they're `contiguous`, so packed
    /// headers hold several values
    pub(crate) fn spacing(self, contiguous: bool) -> u16 {
        if contiguous {
            1
        } else {
            self as u16
        }
    }
}

impl BufferCase {
    pub(crate) fn size(self) -> BufferSize {
        match self {
            Self::Min => BufferSize::min(),
            Self::Default => BufferSize::default(),
            Self::Larger(extra) => {
                BufferSize::saturating(BufferSize::<249>::MIN + usize::from(extra))
            }
        }
    }
}

impl Source {
    /// The address, in a session with `master`
    pub(crate) fn address(self, master: u16) -> u16 {
        match self {
            Self::Master => master,
            Self::OtherMaster => OTHER_MASTER,
            Self::Address(address) => address,
        }
    }
}

impl LinkControl {
    pub(crate) fn to_byte(self) -> u8 {
        let fcb = |set: bool| if set { FCB } else { 0 };
        match self {
            Self::ResetLinkStates => DIR | PRM,
            Self::TestLinkStates { fcb: bit } => DIR | PRM | FCV | fcb(bit) | 0x02,
            Self::ConfirmedUserData { fcb: bit } => DIR | PRM | FCV | fcb(bit) | 0x03,
            Self::UnconfirmedUserData => MASTER_USER_DATA,
            Self::RequestLinkStatus => DIR | PRM | 0x09,
            Self::Raw(control) => control,
        }
    }
}
