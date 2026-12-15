// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Transport segments: splitting the fragments the harness sends into frames, and reassembling
//! the fragments a core sends

use super::frame::{encode_frame, MASTER_USER_DATA};

/// The application bytes of a segment, which leave room in a frame for the transport header
pub(crate) const MAX_SEGMENT_DATA: usize = 249;
/// FIN in the transport header: the last segment of a fragment
const FIN: u8 = 0x80;
/// FIR in the transport header: the first segment of a fragment
const FIR: u8 = 0x40;
/// The sequence bits of the transport header
const SEQUENCE: u8 = 0x3F;

/// A frame the harness sends
#[derive(Clone, Debug)]
pub(crate) struct OutFrame {
    pub(crate) bytes: Vec<u8>,
    /// its control field
    pub(crate) control: u8,
    pub(crate) source: u16,
    pub(crate) destination: u16,
    /// the transport segment its user data holds, if it has any
    pub(crate) segment: Option<Segment>,
}

/// A transport segment the harness sends
#[derive(Clone, Debug)]
pub(crate) struct Segment {
    pub(crate) fir: bool,
    pub(crate) fin: bool,
    /// the sequence, 0 to 63
    pub(crate) seq: u8,
    /// the application bytes
    pub(crate) data: Vec<u8>,
}

impl Segment {
    fn header(&self) -> u8 {
        let bit = |set: bool, bit: u8| if set { bit } else { 0 };
        bit(self.fin, FIN) | bit(self.fir, FIR) | (self.seq & SEQUENCE)
    }

    /// The sequence that follows this segment's
    pub(crate) fn next_seq(&self) -> u8 {
        (self.seq + 1) & SEQUENCE
    }
}

impl OutFrame {
    /// A frame with `control` from `source` to `destination` that carries `segment`, if any
    pub(crate) fn new(
        control: u8,
        destination: u16,
        source: u16,
        segment: Option<Segment>,
    ) -> Self {
        let mut user_data = Vec::new();
        if let Some(segment) = &segment {
            user_data.push(segment.header());
            user_data.extend_from_slice(&segment.data);
        }
        let mut bytes = Vec::new();
        encode_frame(control, destination, source, &user_data, &mut bytes);
        Self {
            bytes,
            control,
            source,
            destination,
            segment,
        }
    }
}

/// The transport sequence of the segments the harness sends
#[derive(Default)]
pub(crate) struct Segmenter {
    seq: u8,
}

impl Segmenter {
    /// `fragment`, which isn't empty, as frames of UNCONFIRMED_USER_DATA from `source` to
    /// `destination`
    pub(crate) fn encode(
        &mut self,
        fragment: &[u8],
        destination: u16,
        source: u16,
    ) -> Vec<OutFrame> {
        let count = fragment.len().div_ceil(MAX_SEGMENT_DATA);
        let mut frames = Vec::with_capacity(count);
        for (index, data) in fragment.chunks(MAX_SEGMENT_DATA).enumerate() {
            let segment = self.segment(index == 0, index + 1 == count, None, data.to_vec());
            frames.push(OutFrame::new(
                MASTER_USER_DATA,
                destination,
                source,
                Some(segment),
            ));
        }
        frames
    }

    /// A segment with `data`, at most [`MAX_SEGMENT_DATA`] bytes, and the next sequence, or
    /// `seq` if there is one
    pub(crate) fn segment(
        &mut self,
        fir: bool,
        fin: bool,
        seq: Option<u8>,
        data: Vec<u8>,
    ) -> Segment {
        let segment = Segment {
            fir,
            fin,
            seq: seq.unwrap_or(self.seq) & SEQUENCE,
            data,
        };
        self.seq = segment.next_seq();
        segment
    }

    /// The sequence of the last segment
    pub(crate) fn last_seq(&self) -> u8 {
        self.seq.wrapping_sub(1) & SEQUENCE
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
