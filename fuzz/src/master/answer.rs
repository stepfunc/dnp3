// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The objects of a response that answers the master's last request as an outstation would,
//! with the fields the case fuzzes: the commands it echoes, the file object it answers with,
//! the time delay of a restart, or measurements

use super::case::{Answer, Descriptor, FileAnswer};
use super::ledger::{Block, Fragment};
use super::objects::{encode, time_delay};
use crate::wire::{
    AUTHENTICATE_FILE, CLOSE_FILE, COLD_RESTART, DELAY_MEASURE, DIRECT_OPERATE, GET_FILE_INFO,
    OPEN_FILE, OPERATE, READ, SELECT, WARM_RESTART, WRITE,
};

/// The free-format qualifier of file objects
const FREE_FORMAT: u8 = 0x5B;

/// The handle the harness opens files with, unless the case says another
const HANDLE: u32 = 0x0F17_E5A1;

/// A request the master sent, as the harness parsed it
#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub(crate) seq: u8,
    pub(crate) function: u8,
    pub(crate) objects: Vec<u8>,
}

/// Append the objects that answer `request` as `answer` says to `out`, the values a handler
/// should see to `fragment`, and return the file block it carries, if any
pub(crate) fn answer(
    request: &Request,
    answer: &Answer,
    out: &mut Vec<u8>,
    fragment: &mut Fragment,
) -> Option<Block> {
    let file = &answer.file;
    let status = answer.status.unwrap_or(0);
    let object = file_object(&request.objects);
    match (request.function, object) {
        (READ, Some((5, payload))) => {
            let block = file_block(payload, file);
            free_format(5, &block_bytes(handle(payload, file), &block), out);
            return Some(block);
        }
        (READ, _) => {
            for object in &answer.objects {
                encode(object, out, fragment);
            }
        }
        (WRITE, Some((5, payload))) => {
            let mut data = handle(payload, file).to_le_bytes().to_vec();
            data.extend_from_slice(&block_number(payload, file).to_le_bytes());
            data.push(status);
            data.extend_from_slice(&file.text);
            free_format(6, &data, out);
        }
        (SELECT | OPERATE | DIRECT_OPERATE, _) => {
            echo(&request.objects, answer, out);
            // an edited byte can turn a command into measurements
            fragment.unknown();
        }
        (COLD_RESTART, _) => time_delay(false, answer.delay, out),
        (WARM_RESTART | DELAY_MEASURE, _) => time_delay(true, answer.delay, out),
        (AUTHENTICATE_FILE, _) => {
            // no user name and no password, both at the offset after the fixed fields
            let mut data = vec![12, 0, 0, 0, 12, 0, 0, 0];
            data.extend_from_slice(&file.auth_key.to_le_bytes());
            free_format(2, &data, out);
        }
        (OPEN_FILE, Some((3, payload))) => {
            let request_id = payload.get(24..26).unwrap_or(&[0, 0]);
            let handle = file.handle.unwrap_or(HANDLE);
            status_object(handle, file, request_id, status, out, fragment);
        }
        (CLOSE_FILE, Some((4, payload))) => {
            let request_id = payload.get(10..12).unwrap_or(&[0, 0]);
            status_object(
                handle(payload, file),
                file,
                request_id,
                status,
                out,
                fragment,
            );
        }
        (GET_FILE_INFO, _) => match file.entries.as_ref().and_then(|x| x.first()) {
            Some(entry) => free_format(7, &descriptor(entry), out),
            None => status_object(0, file, &[0, 0], status.max(1), out, fragment),
        },
        _ => {}
    }
    None
}

/// The variation and payload of the free-format file object that begins `objects`, if one does
fn file_object(objects: &[u8]) -> Option<(u8, &[u8])> {
    match objects {
        [70, var, FREE_FORMAT, 1, size_low, size_high, rest @ ..] => {
            let size = usize::from(u16::from_le_bytes([*size_low, *size_high]));
            Some((*var, rest.get(..size)?))
        }
        _ => None,
    }
}

/// Append a free-format g70 object of variation `var`
fn free_format(var: u8, data: &[u8], out: &mut Vec<u8>) {
    let size = u16::try_from(data.len()).unwrap_or(u16::MAX);
    out.extend_from_slice(&[70, var, FREE_FORMAT, 1]);
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(data);
}

/// Append a file command status (g70v4), whose file size `fragment` notes
fn status_object(
    handle: u32,
    file: &FileAnswer,
    request_id: &[u8],
    status: u8,
    out: &mut Vec<u8>,
    fragment: &mut Fragment,
) {
    fragment.file_size(file.size);
    let mut data = handle.to_le_bytes().to_vec();
    data.extend_from_slice(&file.size.to_le_bytes());
    data.extend_from_slice(&file.max_block_size.to_le_bytes());
    data.extend_from_slice(request_id);
    data.push(status);
    data.extend_from_slice(&file.text);
    free_format(4, &data, out);
}

/// The handle of a request's g70v4 or g70v5 object, or the case's
fn handle(payload: &[u8], file: &FileAnswer) -> u32 {
    file.handle.unwrap_or_else(|| le32(payload, 0))
}

/// The block number of a request's g70v5 object, or the case's
fn block_number(payload: &[u8], file: &FileAnswer) -> u32 {
    file.block.unwrap_or_else(|| le32(payload, 4))
}

/// The block that answers a READ of a file block
fn file_block(payload: &[u8], file: &FileAnswer) -> Block {
    let last = if file.last { 0x8000_0000 } else { 0 };
    let data = match &file.entries {
        Some(entries) => entries.iter().flat_map(descriptor).collect(),
        None => file.data.clone(),
    };
    let mut block = Block {
        number: block_number(payload, file) | last,
        data,
    };
    block.data.truncate(1024);
    block
}

/// The payload of a file transport object (g70v5) for `block` of the file `handle`
fn block_bytes(handle: u32, block: &Block) -> Vec<u8> {
    let mut data = Vec::with_capacity(8 + block.data.len());
    data.extend_from_slice(&handle.to_le_bytes());
    data.extend_from_slice(&block.number.to_le_bytes());
    data.extend_from_slice(&block.data);
    data
}

/// The payload of a file descriptor (g70v7)
fn descriptor(entry: &Descriptor) -> Vec<u8> {
    let name = &entry.name.as_bytes()[..entry.name.len().min(64)];
    let mut data = vec![20, 0];
    data.extend_from_slice(&u16::try_from(name.len()).unwrap_or(0).to_le_bytes());
    data.extend_from_slice(&entry.file_type.to_le_bytes());
    data.extend_from_slice(&entry.size.to_le_bytes());
    data.extend_from_slice(&entry.time.to_le_bytes()[..6]);
    data.extend_from_slice(&entry.permissions.to_le_bytes());
    data.extend_from_slice(&[0, 0]);
    data.extend_from_slice(name);
    data
}

/// Echo the command headers of `objects`, with the case's status in one object, as an
/// outstation answers a SELECT or OPERATE
fn echo(objects: &[u8], answer: &Answer, out: &mut Vec<u8>) {
    let start = out.len();
    out.extend_from_slice(objects);
    if let (Some((at, xor)), false) = (answer.edit, objects.is_empty()) {
        out[start + usize::from(at) % objects.len()] ^= xor;
    }
    let Some(status) = answer.status else {
        return;
    };
    let statuses = status_offsets(objects);
    if !statuses.is_empty() {
        let at = statuses[usize::from(answer.status_at) % statuses.len()];
        out[start + at] = status;
    }
}

/// The offsets in `objects` of the status of each command, as far as they parse
fn status_offsets(objects: &[u8]) -> Vec<usize> {
    let mut offsets = Vec::new();
    let mut at = 0;
    while let Some(&[group, var, qualifier]) = objects.get(at..at + 3) {
        let size = match (group, var) {
            (12, 1) => 11,
            (41, 1 | 3) => 5,
            (41, 2) => 3,
            (41, 4) => 9,
            _ => return offsets,
        };
        let (count, index) = match qualifier {
            0x17 => match objects.get(at + 3) {
                Some(count) => (usize::from(*count), 1),
                None => return offsets,
            },
            0x28 => match objects.get(at + 3..at + 5) {
                Some(count) => (usize::from(u16::from_le_bytes([count[0], count[1]])), 2),
                None => return offsets,
            },
            _ => return offsets,
        };
        at += 3 + index;
        for _ in 0..count {
            at += index + size;
            if at > objects.len() {
                return offsets;
            }
            offsets.push(at - 1);
        }
    }
    offsets
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    match bytes.get(at..at + 4) {
        Some(x) => u32::from_le_bytes([x[0], x[1], x[2], x[3]]),
        None => 0,
    }
}
