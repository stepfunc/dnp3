// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Transport segments: splitting the fragments the harness sends into frames, and reassembling
//! the fragments a core sends

use super::frame::{encode_frame, MASTER_USER_DATA};

/// The application bytes of a segment, which leave room in a frame for the transport header
const MAX_SEGMENT_DATA: usize = 249;
/// FIN in the transport header: the last segment of a fragment
const FIN: u8 = 0x80;
/// FIR in the transport header: the first segment of a fragment
const FIR: u8 = 0x40;
/// The sequence bits of the transport header
const SEQUENCE: u8 = 0x3F;

/// The transport sequence of the segments the harness sends
#[derive(Default)]
pub(crate) struct Segmenter {
    seq: u8,
}

impl Segmenter {
    /// Append `fragment`, which isn't empty, as frames of UNCONFIRMED_USER_DATA from `source` to
    /// `destination`
    pub(crate) fn encode(
        &mut self,
        fragment: &[u8],
        destination: u16,
        source: u16,
        out: &mut Vec<u8>,
    ) {
        let count = fragment.len().div_ceil(MAX_SEGMENT_DATA);
        let mut segment = Vec::with_capacity(1 + MAX_SEGMENT_DATA);
        for (index, data) in fragment.chunks(MAX_SEGMENT_DATA).enumerate() {
            let fir = if index == 0 { FIR } else { 0 };
            let fin = if index + 1 == count { FIN } else { 0 };
            segment.clear();
            segment.push(fin | fir | self.seq);
            segment.extend_from_slice(data);
            encode_frame(MASTER_USER_DATA, destination, source, &segment, out);
            self.seq = (self.seq + 1) & SEQUENCE;
        }
    }
}

/// The fragment a core is sending, reassembled from its segments
#[derive(Default)]
pub(crate) struct Reassembly {
    fragment: Vec<u8>,
    /// the sequence of the next segment, while a fragment is open
    next: Option<u8>,
}

impl Reassembly {
    /// Add `segment`, returning the fragment it completes, if it does. ORACLE: a fragment's
    /// first segment has FIR, the rest follow it in sequence, and a new fragment doesn't begin
    /// before the last one ends
    pub(crate) fn push(&mut self, segment: &[u8]) -> Option<Vec<u8>> {
        let (&header, data) = segment
            .split_first()
            .expect("a segment without a transport header");
        let seq = header & SEQUENCE;
        match self.next {
            None => assert_ne!(header & FIR, 0, "a fragment begins without FIR"),
            Some(next) => {
                assert_eq!(
                    header & FIR,
                    0,
                    "a fragment begins before the last one ends"
                );
                assert_eq!(seq, next, "a segment out of sequence");
            }
        }
        self.fragment.extend_from_slice(data);
        if header & FIN == 0 {
            self.next = Some((seq + 1) & SEQUENCE);
            return None;
        }
        self.next = None;
        Some(std::mem::take(&mut self.fragment))
    }
}
