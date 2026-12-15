// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Whether the objects of a request the master sent parse as object headers, read with the
//! layouts of the objects a master's requests carry
//!
//! A header's qualifier says whether objects follow it only together with what the request
//! means: a READ's headers carry none, but a WRITE may hold headers that name objects without
//! carrying them as well as ones that carry them (times, attributes, IIN). So a header that may
//! be either is read both ways, and the objects parse if one reading takes them to their end.

use crate::wire::READ;

/// The size of an object a request carries in a header with a count, or with an index prefix
fn object_size(group: u8, var: u8) -> Option<usize> {
    let size = match (group, var) {
        // control relay output block, analog output commands
        (12, 1) => 11,
        (41, 1 | 3) => 5,
        (41, 2) => 3,
        (41, 4) => 9,
        // analog input dead-bands
        (34, 1) => 2,
        (34, 2 | 3) => 4,
        // absolute time, time and interval, last recorded time
        (50, 1 | 3) => 6,
        (50, 2) => 10,
        _ => return None,
    };
    Some(size)
}

/// ORACLE: the objects of a request with `function` parse as object headers
pub(crate) fn check_objects(function: u8, objects: &[u8]) {
    assert!(
        parses(function, objects),
        "the objects of a request with function {function} don't parse: {objects:02X?}"
    );
}

/// Whether `objects` parse as the object headers of a request with `function`
fn parses(function: u8, objects: &[u8]) -> bool {
    // the offsets a reading of the headers before them ends at
    let mut reached = vec![false; objects.len() + 1];
    reached[0] = true;
    for at in 0..objects.len() {
        if reached[at] {
            for end in header_ends(function, &objects[at..]) {
                reached[at + end] = true;
            }
        }
    }
    reached[objects.len()]
}

/// Where the header that begins `bytes` may end, for each way of reading it
fn header_ends(function: u8, bytes: &[u8]) -> Vec<usize> {
    let Some((&[group, var, qualifier], rest)) = bytes.split_first_chunk::<3>() else {
        return Vec::new();
    };
    let read = function == READ;
    let mut ends = Vec::new();
    let mut end = |length: Option<usize>| {
        if let Some(length) = length.filter(|x| 3 + x <= bytes.len()) {
            ends.push(3 + length);
        }
    };
    match qualifier {
        0x06 => end(Some(0)),
        0x00 | 0x01 => {
            let width = usize::from(qualifier) + 1;
            end(Some(2 * width));
            match (range_count(rest, width), group, var) {
                (Some(1), 0, _) if !read => {
                    end(attribute(&rest[2 * width..]).map(|x| 2 * width + x))
                }
                (Some(count), 80, 1) if !read => end(Some(2 * width + count.div_ceil(8))),
                _ => {}
            }
        }
        0x07 | 0x08 => {
            let width = usize::from(qualifier) - 6;
            let Some(count) = le(rest, width) else {
                return ends;
            };
            end(Some(width));
            if !read {
                end(object_size(group, var).map(|x| width + count * x));
            }
        }
        0x17 | 0x28 => {
            let width = if qualifier == 0x17 { 1 } else { 2 };
            if let (Some(count), Some(size)) = (le(rest, width), object_size(group, var)) {
                end(Some(width + count * (width + size)));
            }
        }
        0x5B => {
            if let (Some(1), Some(size)) = (le(rest, 1), rest.get(1..3).and_then(|x| le(x, 2))) {
                end(Some(3 + size));
            }
        }
        _ => {}
    }
    ends
}

/// The count of a range of `width`-byte start and stop at the beginning of `bytes`
fn range_count(bytes: &[u8], width: usize) -> Option<usize> {
    let start = le(bytes, width)?;
    let stop = le(bytes.get(width..)?, width)?;
    Some(stop.checked_sub(start)? + 1)
}

/// The bytes of the attribute value that begins `bytes`: data type, length and value
fn attribute(bytes: &[u8]) -> Option<usize> {
    let (&[data_type, length], _) = bytes.split_first_chunk::<2>()?;
    // an extended attribute list's length octet counts from 256
    let extra = if data_type == 255 { 256 } else { 0 };
    Some(2 + usize::from(length) + extra)
}

/// The little-endian number of `width` bytes at the beginning of `bytes`
fn le(bytes: &[u8], width: usize) -> Option<usize> {
    let bytes = bytes.get(..width)?;
    Some(
        bytes
            .iter()
            .rev()
            .fold(0, |value, byte| (value << 8) | usize::from(*byte)),
    )
}
