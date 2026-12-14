// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The input of `outstation_ops`: the channel's configuration and the operations run on it,
//! decoded from the fuzzer's bytes

use arbitrary::Arbitrary;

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
    /// the smallest response buffers there are, rather than the default
    pub(crate) small_buffers: bool,
    /// the events each class buffers
    pub(crate) max_events: u8,
    /// whether a malformed frame ends the session, rather than being skipped
    pub(crate) close_on_error: bool,
}

/// How the outstations' application answers
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) struct ApplicationCase {
    pub(crate) controls_succeed: bool,
    /// what time writes and freezes return
    pub(crate) result: Answer,
    pub(crate) cold_restart: bool,
    pub(crate) write_dead_bands: bool,
    pub(crate) assign_class: bool,
    pub(crate) iin: ApplicationIinCase,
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
    /// The last request again, byte for byte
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
    /// A frame with any control field and no user data
    LinkHeader {
        control: u8,
        destination: u16,
        source: u16,
    },
    /// Time passes, the channel running at each deadline it reports on the way
    Advance { seconds: u8, millis: u16 },
    Binary {
        station: Station,
        index: u8,
        value: bool,
        flags: u8,
    },
    Analog {
        station: Station,
        index: u8,
        value: f64,
    },
    Counter {
        station: Station,
        index: u8,
        value: u32,
    },
    /// The session ends and a new one begins, with the configured master or another one
    NewSession { other_master: bool },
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
    /// a 16-bit analog output (g41v2)
    Analog16 {
        index: u8,
        value: i16,
        status: u8,
    },
    /// an absolute time (g50v1)
    Time(u64),
    /// the restart IIN bit (g80v1, index 7)
    ClearRestart(bool),
    /// a 16-bit analog input dead-band (g34v1)
    DeadBand(u8, u16),
    Raw(Vec<u8>),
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
            Self::Analog16 {
                index,
                value,
                status,
            } => {
                out.extend_from_slice(&[41, 2, 0x17, 1, *index]);
                out.extend_from_slice(&value.to_le_bytes());
                out.push(*status);
            }
            Self::Time(millis) => {
                out.extend_from_slice(&[50, 1, 0x07, 1]);
                out.extend_from_slice(&millis.to_le_bytes()[..6]);
            }
            Self::ClearRestart(value) => {
                out.extend_from_slice(&[80, 1, 0x00, 7, 7, u8::from(*value)]);
            }
            Self::DeadBand(index, value) => {
                out.extend_from_slice(&[34, 1, 0x17, 1, *index]);
                out.extend_from_slice(&value.to_le_bytes());
            }
            Self::Raw(bytes) => out.extend_from_slice(bytes),
        }
    }
}
