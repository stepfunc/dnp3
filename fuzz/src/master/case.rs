// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The input of `master_ops`: the master's configuration and the operations run on it, decoded
//! from the fuzzer's bytes. The first variant of each enum, and `None`, are the well-formed
//! choice, so a short input runs a well-behaved outstation

use arbitrary::Arbitrary;
use dnp3_core::app::BufferSize;

/// The master's link address
pub(crate) const MASTER: u16 = 1;
/// The outstations the master may have associations with
pub(crate) const STATIONS: [u16; 3] = [10, 11, 12];
/// An outstation the master never has an association with
pub(crate) const UNKNOWN: u16 = 20;
/// Every outstation the harness speaks for: [`STATIONS`], then [`UNKNOWN`]
pub(crate) const SOURCES: [u16; 4] = [STATIONS[0], STATIONS[1], STATIONS[2], UNKNOWN];

/// A master, and what happens to it
#[derive(Arbitrary, Debug)]
pub struct Case {
    pub(crate) master: MasterCase,
    /// the association each of [`STATIONS`] has at the start, if any
    pub(crate) associations: [Option<AssociationCase>; 3],
    pub(crate) ops: Vec<Op>,
}

/// How the master is configured
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) struct MasterCase {
    /// the smallest transmit buffer there is, rather than the default
    pub(crate) small_tx: bool,
    /// a receive buffer of 4096 bytes, rather than 2048
    pub(crate) large_rx: bool,
    pub(crate) zero_length_strings: bool,
    /// whether a malformed frame ends the session, rather than being skipped
    pub(crate) close_on_error: bool,
    /// the wall clock, in milliseconds when the monotonic clock is at 0, or `None` if the system
    /// time isn't available
    pub(crate) wall: Option<u32>,
    /// whether the master logs, and at what decode level
    pub(crate) log: Option<LogCase>,
}

impl MasterCase {
    /// The transmit buffer: the largest request the master may send
    pub(crate) fn tx_buffer(&self) -> BufferSize {
        if self.small_tx {
            BufferSize::min()
        } else {
            BufferSize::default()
        }
    }

    /// The receive buffer: the largest response the master may accept
    pub(crate) fn rx_buffer(&self) -> usize {
        if self.large_rx {
            4096
        } else {
            2048
        }
    }
}

/// The decode levels of the application, transport and link layers, modulo how many there are
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) struct LogCase {
    pub(crate) application: u8,
    pub(crate) transport: u8,
    pub(crate) link: u8,
}

/// How an association is configured
#[derive(Arbitrary, Debug, Clone)]
pub(crate) struct AssociationCase {
    /// the response timeout in units of 100 ms, plus 100 ms
    pub(crate) response_timeout: u8,
    /// class 1 to 3 in bits 0 to 2
    pub(crate) disable_unsolicited: u8,
    pub(crate) enable_unsolicited: u8,
    pub(crate) integrity: ClassesCase,
    pub(crate) auto_time_sync: Option<SyncProcedure>,
    /// the minimum and maximum retry delays, in units of 100 ms
    pub(crate) retry: (u8, u8),
    /// the keep-alive period in seconds, plus 1
    pub(crate) keep_alive: Option<u8>,
    pub(crate) overflow_scan: bool,
    pub(crate) event_scan: u8,
    /// the most queued user requests, less 1, modulo 16
    pub(crate) max_queued: u8,
    pub(crate) polls: Vec<PollCase>,
}

/// A periodic poll
#[derive(Arbitrary, Debug, Clone)]
pub(crate) struct PollCase {
    pub(crate) read: Vec<ReadHeader>,
    /// the period in units of 100 ms, plus 100 ms
    pub(crate) period: u8,
}

/// The classes of a class scan
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) struct ClassesCase {
    pub(crate) class0: bool,
    /// class 1 to 3 in bits 0 to 2
    pub(crate) events: u8,
}

#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum SyncProcedure {
    Lan,
    NonLan,
    DirectWriteAbsTime,
}

/// One thing that happens to the master
#[derive(Arbitrary, Debug)]
pub(crate) enum Op {
    /// A solicited response from an outstation
    Respond(Respond),
    /// An unsolicited response from an outstation
    Unsolicited(Unsolicited),
    /// A user request
    User { to: To, request: UserRequest },
    /// Time passes, the master running at each deadline it reports on the way
    Advance { seconds: u8, millis: u16 },
    /// A frame with any control field and no user data, from an outstation to the master
    LinkFrame { from: Source, control: LinkControl },
    /// A solicited response with one byte of its frames changed
    Corrupt { respond: Respond, at: u16, xor: u8 },
    /// Bytes straight into the master's read
    Bytes(Vec<u8>),
    /// From now on, the master reads at most this many bytes at once, plus 1, or as many as it
    /// has space for if `None`
    ReadSize(Option<u8>),
    /// The wall clock changes, as [`MasterCase::wall`] says
    Wall(Option<u32>),
    /// The associations and polls change: during a session, or between two if it follows the
    /// end of one
    Manage(Manage),
    /// The session ends, and after `gap` milliseconds without one a new one begins
    EndSession { reason: Reason, gap: u16 },
    /// The next run of the master stops after this many polls once it has read its input, or
    /// this many plus 1 if it has none, as a driver may handle a request between two polls
    Interrupt(u8),
    /// The next run of the master stops writing a transmission after this many frames, once it
    /// has read its input: it drops the token of the next frame, as a driver whose write is
    /// cancelled does
    Stop(u8),
}

/// A change to the associations and polls
#[derive(Arbitrary, Debug)]
pub(crate) enum Manage {
    AddAssociation {
        station: Station,
        config: AssociationCase,
    },
    RemoveAssociation(Station),
    AddPoll {
        station: Station,
        poll: PollCase,
    },
    /// Demand the poll added this many polls ago, modulo the polls added
    DemandPoll(u8),
    RemovePoll(u8),
}

#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum Station {
    First,
    Second,
    Third,
}

impl Station {
    pub(crate) fn index(self) -> usize {
        match self {
            Self::First => 0,
            Self::Second => 1,
            Self::Third => 2,
        }
    }
}

/// Where a user request goes
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum To {
    Station(Station),
    Unknown,
}

/// Which outstation a frame or response comes from
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum Source {
    /// the one the master sent its last request to
    Requested,
    Station(Station),
    Unknown,
}

/// Why a session ends
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum Reason {
    Disconnected,
    Disabled,
    Shutdown,
    /// the session is dropped without being ended
    Dropped,
}

/// The control field of a link frame
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum LinkControl {
    LinkStatus,
    RequestLinkStatus,
    Ack,
    Nack,
    NotSupported,
    ResetLinkStates,
    TestLinkStates { fcb: bool },
    ConfirmedUserData { fcb: bool },
    Other(u8),
}

/// A solicited response
#[derive(Arbitrary, Debug)]
pub(crate) struct Respond {
    pub(crate) from: Source,
    pub(crate) part: Part,
    pub(crate) con: bool,
    /// an offset from the sequence of the request, or of the next fragment of a response in
    /// several
    pub(crate) seq: Option<u8>,
    /// the IIN bits, rather than none
    pub(crate) iin: Option<(u8, u8)>,
    /// a fuzzed function code and UNS bit, rather than RESPONSE without UNS
    pub(crate) function: Option<(u8, bool)>,
    /// to another address than the master's
    pub(crate) destination: Option<u16>,
    pub(crate) body: Body,
    /// whether the application aborts a read on this fragment
    pub(crate) abort: bool,
}

/// Which fragment of a response it is
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum Part {
    Only,
    First,
    Middle,
    Last,
}

/// An unsolicited response
#[derive(Arbitrary, Debug)]
pub(crate) struct Unsolicited {
    pub(crate) from: Source,
    /// whether CON is clear, rather than set
    pub(crate) no_confirm: bool,
    /// the sequence after the station's last unsolicited response, or the same one
    pub(crate) repeat: bool,
    pub(crate) seq_offset: Option<u8>,
    pub(crate) iin: Option<(u8, u8)>,
    /// fuzzed FIR, FIN, UNS and function, rather than an unsolicited response in one fragment
    pub(crate) fuzzed: Option<(bool, bool, bool, u8)>,
    pub(crate) objects: Vec<Object>,
    pub(crate) abort: bool,
}

/// The objects of a solicited response
#[derive(Arbitrary, Debug)]
pub(crate) enum Body {
    /// what the request asks for: the objects it echoes, the file object it answers, or
    /// measurements
    Answer(Answer),
    /// objects of any kind, or none
    Objects(Vec<Object>),
}

/// The fuzzed fields of an answer to the master's last request
#[derive(Arbitrary, Debug)]
pub(crate) struct Answer {
    /// a command status for each echoed object, or a file status, rather than success
    pub(crate) status: Option<u8>,
    /// which echoed object gets the status
    pub(crate) status_at: u8,
    /// a byte of the echoed objects, at this offset modulo their length, changed by this
    pub(crate) edit: Option<(u16, u8)>,
    /// a time delay, for a restart or DELAY_MEASURE
    pub(crate) delay: u16,
    pub(crate) file: FileAnswer,
    /// the measurements of a READ
    pub(crate) objects: Vec<Object>,
}

/// The fuzzed fields of an answer to a file request
#[derive(Arbitrary, Debug)]
pub(crate) struct FileAnswer {
    /// a handle other than the request's
    pub(crate) handle: Option<u32>,
    /// a block number other than the requested one
    pub(crate) block: Option<u32>,
    /// whether a file block is the last one
    pub(crate) last: bool,
    pub(crate) auth_key: u32,
    pub(crate) size: u32,
    pub(crate) max_block_size: u16,
    pub(crate) data: Vec<u8>,
    /// the directory entries of a block, rather than `data`
    pub(crate) entries: Option<Vec<Descriptor>>,
    pub(crate) text: Vec<u8>,
}

/// A file descriptor (g70v7)
#[derive(Arbitrary, Debug)]
pub(crate) struct Descriptor {
    pub(crate) name: String,
    pub(crate) file_type: u16,
    pub(crate) size: u32,
    pub(crate) time: u64,
    pub(crate) permissions: u16,
}

/// An object header of a response, with its objects
#[derive(Arbitrary, Debug)]
pub(crate) enum Object {
    /// measurements of one of the variations the master extracts
    Measurements {
        /// which variation, modulo how many there are
        variation: u8,
        /// a qualifier other than the variation's usual one
        qualifier: Option<Qualifier>,
        start: u16,
        count: u8,
        /// the bytes of the values, repeated as needed
        data: Vec<u8>,
    },
    /// a common time of occurrence (g51v1, or g51v2 if not synchronized)
    Cto { synchronized: bool, time: u64 },
    /// an absolute time (g50v1)
    AbsoluteTime(u64),
    /// a time delay (g52v1, or g52v2 if fine)
    TimeDelay { fine: bool, value: u16 },
    /// an octet string, an event (g111) or not (g110)
    OctetString {
        event: bool,
        index: u16,
        value: Vec<u8>,
    },
    /// a device attribute (g0)
    Attribute {
        variation: u8,
        set: u8,
        data_type: AttrType,
        value: Vec<u8>,
    },
    /// the internal indications as packed bits (g80v1)
    Indications { start: u8, bits: u16 },
    /// any bytes
    Raw(Vec<u8>),
}

/// The qualifier of measurements
#[derive(Arbitrary, Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) enum Qualifier {
    Range8,
    Range16,
    Prefix8,
    Prefix16,
    /// a count without indices (0x07)
    Count8,
    AllObjects,
}

/// The data type of a device attribute
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum AttrType {
    VisibleString,
    UnsignedInt,
    SignedInt,
    FloatingPoint,
    OctetString,
    BitString,
    Dnp3Time,
    AttrList,
    ExtAttrList,
    Other(u8),
}

/// A request a user makes through the master's API
#[derive(Arbitrary, Debug)]
pub(crate) enum UserRequest {
    Read(Vec<ReadHeader>),
    /// a read into a reader of its own
    ReadWith(Vec<ReadHeader>),
    EmptyResponse {
        function: EmptyFunction,
        headers: Vec<RequestHeader>,
    },
    Operate {
        select_before_operate: bool,
        commands: Vec<CommandCase>,
    },
    OperateNoAck(Vec<CommandCase>),
    ColdRestart,
    WarmRestart,
    TimeSync(SyncProcedure),
    DeadBands(Vec<DeadBandCase>),
    LinkStatus,
    FileAuth {
        user: String,
        password: String,
    },
    OpenFile {
        name: String,
        mode: OpenModeCase,
        auth_key: u32,
        size: u32,
        permissions: u16,
        max_block_size: u16,
    },
    WriteBlock {
        handle: u32,
        block: u32,
        data: Vec<u8>,
    },
    CloseFile(u32),
    FileInfo(String),
    ReadFile {
        path: String,
        config: FileReadCase,
        /// whether the reader aborts when told the file is open
        abort_open: bool,
        /// the block on which the reader aborts, if any
        abort_block: Option<u8>,
    },
    ReadDirectory {
        path: String,
        config: FileReadCase,
    },
}

/// How a file is read
#[derive(Arbitrary, Debug)]
pub(crate) struct FileReadCase {
    pub(crate) max_block_size: u16,
    pub(crate) max_file_size: Option<u16>,
    pub(crate) credentials: Option<(String, String)>,
}

#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum OpenModeCase {
    Read,
    Write,
    Append,
}

/// One header of a READ
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum ReadHeader {
    Classes(ClassesCase),
    /// a variation, modulo how many [`super::requests`] can read, with qualifier 0x06
    All(u8),
    Range8(u8, u8, u8),
    Range16(u8, u16, u16),
    Count8(u8, u8),
    Count16(u8, u16),
    /// a device attribute variation of a set
    Attribute(u8, u8),
}

/// The functions that expect an empty response
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum EmptyFunction {
    Write,
    ImmediateFreeze,
    FreezeClear,
    FreezeAtTime,
    InitializeData,
    InitializeApplication,
    StartApplication,
    StopApplication,
    EnableUnsolicited,
    DisableUnsolicited,
    AssignClass,
    RecordCurrentTime,
}

/// One header of a request that expects an empty response
#[derive(Arbitrary, Debug)]
pub(crate) enum RequestHeader {
    Read(ReadHeader),
    FreezeInterval {
        time: u64,
        interval: u32,
    },
    Attribute {
        set: u8,
        variation: u8,
        value: AttrValueCase,
    },
}

/// The value of a device attribute a request writes
#[derive(Arbitrary, Debug)]
pub(crate) enum AttrValueCase {
    VisibleString(String),
    UnsignedInt(u32),
    SignedInt(i32),
    F32(f32),
    F64(f64),
    OctetString(Vec<u8>),
    Dnp3Time(u64),
    BitString(Vec<u8>),
}

/// A command, and whether it begins a new header
#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) struct CommandCase {
    pub(crate) command: Command,
    pub(crate) index: u16,
    /// a one-byte index, if the index fits
    pub(crate) narrow: bool,
    pub(crate) new_header: bool,
}

#[derive(Arbitrary, Debug, Copy, Clone)]
pub(crate) enum Command {
    Crob {
        control: u8,
        count: u8,
        on_time: u32,
        off_time: u32,
    },
    I32(i32),
    I16(i16),
    F32(f32),
    F64(f64),
}

/// A dead-band header
#[derive(Arbitrary, Debug)]
pub(crate) enum DeadBandCase {
    U16U8(Vec<(u8, u16)>),
    U16U16(Vec<(u16, u16)>),
    U32U8(Vec<(u8, u32)>),
    U32U16(Vec<(u16, u32)>),
    F32U8(Vec<(u8, f32)>),
    F32U16(Vec<(u16, f32)>),
}
