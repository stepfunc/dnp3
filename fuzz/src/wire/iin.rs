// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! READs of internal indications (g80v1) and the objects that answer them

use super::Iin;

/// The group of internal indications, and its one variation, the packed bits
const IIN_GROUP: u8 = 80;
const PACKED: u8 = 1;
/// The qualifiers of a one-byte and a two-byte start and stop
const RANGE8: u8 = 0x00;
const RANGE16: u8 = 0x01;
/// The last IIN index: IIN1.0 is index 0 and IIN2.7 index 15
const LAST_INDEX: u16 = 15;

/// What a READ of g80v1 ranges alone asks for
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct IinRead {
    /// the indices it names that exist, bit 0 being IIN1.0 and bit 15 IIN2.7
    pub(crate) indices: u16,
    /// whether it names an index past the last one
    pub(crate) past_end: bool,
}

/// What a READ of `objects` asks for, if it names g80v1 ranges and nothing else, each with a
/// start no greater than its stop
pub(crate) fn reads_only_iin(mut objects: &[u8]) -> Option<IinRead> {
    let mut read = IinRead::default();
    while !objects.is_empty() {
        let (&[group, variation, qualifier], rest) = objects.split_first_chunk::<3>()?;
        if (group, variation) != (IIN_GROUP, PACKED) {
            return None;
        }
        let (start, stop, rest) = match qualifier {
            RANGE8 => {
                let (&[start, stop], rest) = rest.split_first_chunk::<2>()?;
                (u16::from(start), u16::from(stop), rest)
            }
            RANGE16 => {
                let (&[a, b, c, d], rest) = rest.split_first_chunk::<4>()?;
                (u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]), rest)
            }
            _ => return None,
        };
        if start > stop {
            return None;
        }
        for index in start..=stop.min(LAST_INDEX) {
            read.indices |= 1 << index;
        }
        read.past_end |= stop > LAST_INDEX;
        objects = rest;
    }
    (read != IinRead::default()).then_some(read)
}

/// The objects that report the bits of `iin` at `indices`: a g80v1 object with a one-byte start
/// and stop for each run of consecutive indices, in ascending order, the first index of a run in
/// the low bit of its first byte, and the bits of the last byte past the run zero
pub(crate) fn iin_objects(indices: u16, iin: Iin) -> Vec<u8> {
    let bits = u16::from_le_bytes([iin.iin1, iin.iin2]);
    let has = |index: u16| index <= LAST_INDEX && indices >> index & 1 != 0;
    let mut objects = Vec::new();
    let mut index = 0;
    while index <= LAST_INDEX {
        if !has(index) {
            index += 1;
            continue;
        }
        let start = index;
        while has(index + 1) {
            index += 1;
        }
        let byte = |index: u16| u8::try_from(index).expect("an IIN index");
        objects.extend_from_slice(&[IIN_GROUP, PACKED, RANGE8, byte(start), byte(index)]);
        let mut packed = vec![0u8; usize::from(index - start) / 8 + 1];
        for (bit, at) in (start..=index).enumerate() {
            if bits >> at & 1 != 0 {
                packed[bit / 8] |= 1 << (bit % 8);
            }
        }
        objects.extend_from_slice(&packed);
        index += 1;
    }
    objects
}
