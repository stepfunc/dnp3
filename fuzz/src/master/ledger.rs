// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What each of the harness's outstations sent, in order, for checking what the master's read
//! handlers and file readers report against it
//!
//! The master may discard a fragment or a block, but it may not invent, reorder or repeat what
//! it delivers: the fragments a handler sees are a subsequence of those the outstation sent, and
//! each is checked whole once the handler is told it ended. A fragment's values are delivered
//! in order, every value of a header the harness encoded with its variation's usual qualifier
//! among them. The values of a header with a fuzzed qualifier, and device attributes, which the
//! master may reject, may be left out, and from objects the harness didn't encode itself on,
//! anything may follow.

use dnp3_core::app::measurement::Time;
use dnp3_core::app::Variation;

use crate::wire::UNSOLICITED_RESPONSE;

/// The fragment header the read handler is told of
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Header {
    pub(crate) control: u8,
    pub(crate) function: u8,
    pub(crate) iin: (u8, u8),
}

/// The value of a measurement, a time, a string or an attribute, as both sides can express it
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Data {
    /// a number: a state, an integer, the bits of a float (any NaN as [`NAN`]) or a status
    Number(u64),
    Bytes(Vec<u8>),
    /// a device attribute of a set: its value, or `None` if it isn't a valid encoding
    Attribute {
        set: u8,
        value: Option<AttrData>,
    },
}

/// The value of a device attribute
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum AttrData {
    VisibleString(Vec<u8>),
    Unsigned(u32),
    Signed(i32),
    /// the bits of a single-precision float
    F32(u32),
    /// the bits of a double-precision float
    F64(u64),
    OctetString(Vec<u8>),
    BitString(Vec<u8>),
    Time(u64),
    /// the variations of a list, each with whether it's writable
    List(Vec<(u8, bool)>),
    /// a value of the default set the master reads as a boolean
    Bool(bool),
}

impl AttrData {
    /// Whether a handler seeing `seen` was sent `self`: a boolean is a signed integer, true if 1
    fn matches(&self, seen: &Self) -> bool {
        match (self, seen) {
            (Self::Signed(value), Self::Bool(seen)) => (*value == 1) == *seen,
            _ => self == seen,
        }
    }
}

/// How every NaN compares
const NAN: u64 = u64::MAX;

impl Data {
    pub(crate) fn float(value: f64) -> Self {
        if value.is_nan() {
            Self::Number(NAN)
        } else {
            Self::Number(value.to_bits())
        }
    }

    fn matches(&self, seen: &Self) -> bool {
        match (self, seen) {
            (
                Self::Attribute { set, value },
                Self::Attribute {
                    set: seen_set,
                    value: Some(seen),
                },
            ) => set == seen_set && value.as_ref().is_some_and(|x| x.matches(seen)),
            _ => self == seen,
        }
    }
}

/// What the harness knows of the time of a value it sent
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum TimeCheck {
    /// the value has no time
    Absent,
    /// an absolute time, which the master reports as synchronized
    Absolute(u64),
    /// a relative time, not compared
    Unchecked,
}

/// The header information of a measurement: its qualifier, and whether its variation is an
/// event's and has flags
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Info {
    pub(crate) qualifier: u8,
    pub(crate) event: bool,
    pub(crate) flags: bool,
}

/// A value as the harness sent it
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Expected {
    pub(crate) variation: Variation,
    pub(crate) index: u16,
    pub(crate) data: Data,
    /// the flags, or the status of a command event, if the variation carries them
    pub(crate) flags: Option<u8>,
    pub(crate) time: TimeCheck,
    /// the header information, for a measurement
    pub(crate) info: Option<Info>,
}

/// A value as a handler received it
#[derive(Clone, Debug)]
pub(crate) struct Observed {
    pub(crate) variation: Variation,
    pub(crate) index: u16,
    pub(crate) data: Data,
    pub(crate) flags: u8,
    pub(crate) time: Option<Time>,
    pub(crate) info: Info,
}

impl Expected {
    fn matches(&self, observed: &Observed) -> bool {
        let time = match (self.time, observed.time) {
            (TimeCheck::Absent, None) | (TimeCheck::Unchecked, _) => true,
            (TimeCheck::Absolute(expected), Some(Time::Synchronized(time))) => {
                time.raw_value() == expected
            }
            _ => false,
        };
        self.variation == observed.variation
            && self.index == observed.index
            && self.data.matches(&observed.data)
            && self.flags.is_none_or(|x| x == observed.flags)
            && self.info.is_none_or(|x| x == observed.info)
            && time
    }
}

/// One entry of the values of a fragment
#[derive(Clone, Debug)]
enum Item {
    /// a value the master delivers if it delivers the fragment
    Value(Expected),
    /// a value the master may not deliver
    Optional(Expected),
    /// any number of values the harness didn't encode itself
    Any,
}

/// The values of a fragment the harness builds, and the file sizes it carries
#[derive(Default)]
pub(crate) struct Fragment {
    items: Vec<Item>,
    sizes: Vec<u32>,
}

impl Fragment {
    pub(crate) fn value(&mut self, value: Expected) {
        self.items.push(Item::Value(value));
    }

    /// A value the master may reject
    pub(crate) fn optional(&mut self, value: Expected) {
        self.items.push(Item::Optional(value));
    }

    /// Objects the harness doesn't know the values of
    pub(crate) fn unknown(&mut self) {
        self.items.push(Item::Any);
    }

    /// A file command status (g70v4) with the file size `size`
    pub(crate) fn file_size(&mut self, size: u32) {
        self.sizes.push(size);
    }

    fn has_unknown(&self) -> bool {
        self.items.iter().any(|x| matches!(x, Item::Any))
    }
}

/// Whether a handler that saw `values` between a fragment's callbacks was sent `items`: the
/// values match items in order, each value the master delivers if it delivers the fragment
/// among them, until objects the harness didn't encode itself, after which anything matches
fn accepts(items: &[Item], values: &[Observed]) -> bool {
    // the positions in `items` the next value may match from. Of two with only values the master
    // may leave out between them, the first can skip to the second, so only it is kept
    let mut states = vec![0];
    for value in values {
        let mut next = Vec::new();
        // the last position a walk from an earlier state reached
        let mut covered = None;
        for &from in &states {
            if covered.is_some_and(|x| from <= x) {
                continue;
            }
            match walk(items, from, value, &mut next) {
                Some(reached) => covered = Some(reached),
                None => return true,
            }
        }
        next.sort_unstable();
        next.dedup();
        if next.is_empty() {
            return false;
        }
        states = next;
    }
    // what's left of the items after one of the states may all be left out
    states.iter().any(|&from| {
        items[from..]
            .iter()
            .find(|x| !matches!(x, Item::Optional(_)))
            .is_none_or(|x| matches!(x, Item::Any))
    })
}

/// Walk `items` from `from`, past values the master may leave out, to the first it delivers:
/// add to `next` the positions after the first value on the way that `value` matches and after
/// the one it stops at if `value` matches it. Returns where it stopped, or `None` if it reached
/// objects the harness didn't encode itself, which match anything that follows
fn walk(items: &[Item], from: usize, value: &Observed, next: &mut Vec<usize>) -> Option<usize> {
    let mut skipped_match = false;
    for (at, item) in items.iter().enumerate().skip(from) {
        match item {
            Item::Any => return None,
            Item::Value(x) => {
                if x.matches(value) {
                    next.push(at + 1);
                }
                return Some(at);
            }
            Item::Optional(x) => {
                if !skipped_match && x.matches(value) {
                    next.push(at + 1);
                    skipped_match = true;
                }
            }
        }
    }
    Some(items.len())
}

/// A file block, as the harness sent it
pub(crate) struct Block {
    /// the block number, with the bit that marks the last block
    pub(crate) number: u32,
    pub(crate) data: Vec<u8>,
}

/// A fragment one outstation sent
struct SentFragment {
    header: Header,
    items: Vec<Item>,
    /// its bytes, if it's an unsolicited response
    unsolicited: Option<Vec<u8>>,
}

/// What one outstation sent, and how far the handlers' reports got through it
#[derive(Default)]
struct Sent {
    fragments: Vec<SentFragment>,
    position: usize,
    /// the blocks the harness encoded: number and data
    blocks: Vec<(u32, Vec<u8>)>,
    block_position: usize,
    /// the file sizes of the session
    sizes: Vec<u32>,
    /// whether a fragment sent since the master last waited, in objects the harness didn't
    /// encode itself, may hold a file block of any number and data, or a file size of any size
    any_block: bool,
    any_size: bool,
    /// the last unsolicited response a handler was told of in the session
    last_unsolicited: LastUnsolicited,
}

/// The last unsolicited response a handler of an outstation was told of in the session
#[derive(Default)]
enum LastUnsolicited {
    #[default]
    Nothing,
    /// one of several the outstation sent with the same header, whose control field is
    /// `control`
    Unknown { control: u8 },
    /// the bytes of the one
    Known(Vec<u8>),
}

/// What every outstation sent
#[derive(Default)]
pub(crate) struct Ledger {
    sent: [Sent; 4],
}

/// The object headers of a file transport (g70v5) and of a file command status (g70v4)
const BLOCK_HEADER: [u8; 3] = [70, 5, 0x5B];
const STATUS_HEADER: [u8; 3] = [70, 4, 0x5B];

impl Ledger {
    /// The outstation `station` sent the fragment `bytes`, whose header is `header`, with the
    /// values of `fragment` and the file block `block`
    pub(crate) fn fragment(
        &mut self,
        station: usize,
        header: Header,
        bytes: &[u8],
        fragment: Fragment,
        block: Option<Block>,
    ) {
        let sent = &mut self.sent[station];
        let unsolicited = header.function == UNSOLICITED_RESPONSE;
        if fragment.has_unknown() {
            // a file object of any number, size and data may be among the objects, which the
            // master delivers before it waits
            sent.any_block |= contains(bytes, &BLOCK_HEADER);
            sent.any_size |= contains(bytes, &STATUS_HEADER);
        }
        if let Some(block) = block {
            sent.blocks.push((block.number & BLOCK_NUMBER, block.data));
        }
        sent.sizes.extend_from_slice(&fragment.sizes);
        sent.fragments.push(SentFragment {
            header,
            items: fragment.items,
            unsolicited: unsolicited.then(|| bytes.to_vec()),
        });
    }

    /// A new session began: what was sent before can't be delivered any more
    pub(crate) fn begin_session(&mut self) {
        for sent in &mut self.sent {
            sent.position = sent.fragments.len();
            sent.block_position = sent.blocks.len();
            sent.sizes.clear();
            sent.last_unsolicited = LastUnsolicited::Nothing;
        }
        self.end_run();
    }

    /// The master waited, having handled every fragment it read
    pub(crate) fn end_run(&mut self) {
        for sent in &mut self.sent {
            sent.any_block = false;
            sent.any_size = false;
        }
    }

    /// The master has a new association with `station`, which has delivered nothing
    pub(crate) fn new_association(&mut self, station: usize) {
        self.sent[station].last_unsolicited = LastUnsolicited::Nothing;
    }

    /// ORACLE: a handler of `station` sees only fragments that outstation sent, in order, each
    /// once, with their values as [`SentFragment::accepts`] says; and not an unsolicited
    /// response equal to the last one delivered, which is a duplicate
    pub(crate) fn see(&mut self, station: usize, header: Header, values: &[Observed]) {
        let sent = &mut self.sent[station];
        let last = match &sent.last_unsolicited {
            LastUnsolicited::Known(bytes) => Some(&bytes[..]),
            LastUnsolicited::Nothing | LastUnsolicited::Unknown { .. } => None,
        };
        let mut candidates = sent.fragments[sent.position..]
            .iter()
            .enumerate()
            .filter(|(_, x)| {
                let duplicate = x.unsolicited.is_some() && x.unsolicited.as_deref() == last;
                x.header == header && !duplicate && accepts(&x.items, values)
            })
            .map(|(offset, _)| offset);
        let found = candidates.next();
        // the first a handler may have seen, which leaves the most for later
        let certain = candidates.next().is_none();
        let Some(offset) = found else {
            panic!(
                "outstation {station}'s handler saw a fragment with {header:?} and {} values, \
                 which it wasn't sent after fragment {}: {values:?}",
                values.len(),
                sent.position
            );
        };
        let index = sent.position + offset;
        if let Some(bytes) = &sent.fragments[index].unsolicited {
            // if the handler may have seen another, the harness doesn't know which it was
            sent.last_unsolicited = if certain {
                LastUnsolicited::Known(bytes.clone())
            } else {
                LastUnsolicited::Unknown {
                    control: header.control,
                }
            };
        }
        sent.position = index + 1;
    }

    /// ORACLE: the application of `station` is told of a duplicate only once a handler was told
    /// of an unsolicited response in the session, and only if that outstation sent it again
    /// after the fragments the handlers saw, when the harness knows which it was. Returns the
    /// duplicate's control field
    pub(crate) fn see_duplicate(&mut self, station: usize) -> u8 {
        let sent = &mut self.sent[station];
        let bytes = match &sent.last_unsolicited {
            LastUnsolicited::Nothing => panic!(
                "outstation {station}'s application was told of a duplicate, with no unsolicited \
                 response delivered in the session"
            ),
            LastUnsolicited::Unknown { control } => return *control,
            LastUnsolicited::Known(bytes) => bytes,
        };
        let Some(offset) = sent.fragments[sent.position..]
            .iter()
            .position(|x| x.unsolicited.as_ref() == Some(bytes))
        else {
            panic!(
                "outstation {station}'s application was told of a duplicate, which it wasn't sent \
                 after fragment {}",
                sent.position
            );
        };
        sent.position += offset + 1;
        bytes[0]
    }

    /// ORACLE: a file reader of `station` gets only blocks that outstation sent, in order, each
    /// once, with the number they were sent with, less the bit that marks the last block, or
    /// any block objects the harness didn't encode itself may hold, in a fragment sent since the
    /// master last waited
    pub(crate) fn see_block(&mut self, station: usize, number: u32, data: &[u8]) {
        let sent = &mut self.sent[station];
        let found = sent.blocks[sent.block_position..]
            .iter()
            .position(|(sent_number, sent_data)| *sent_number == number && sent_data == data);
        match found {
            Some(offset) => sent.block_position += offset + 1,
            None => assert!(
                sent.any_block,
                "a file reader got block {number}, which it wasn't sent"
            ),
        }
    }

    /// ORACLE: a file reader of `station` is told the size of a file that outstation sent in the
    /// session, or one that objects the harness didn't encode itself may hold, in a fragment sent
    /// since the master last waited
    pub(crate) fn see_size(&self, station: usize, size: u32) {
        let sent = &self.sent[station];
        assert!(
            sent.any_size || sent.sizes.contains(&size),
            "a file reader was told of a file of {size} bytes, which it wasn't sent"
        );
    }
}

fn contains(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|x| x == part)
}

/// The bits of a block number that number it, without the bit that marks the last block
const BLOCK_NUMBER: u32 = 0x7FFF_FFFF;
