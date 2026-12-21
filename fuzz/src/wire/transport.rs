// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Transport segments: splitting the fragments the harness sends into frames, and reassembling
//! the fragments a core sends

use super::frame::{encode_frame, Frame, MASTER_USER_DATA};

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

/// The transport sequence of the segments the harness sends from one side of a channel
pub(crate) struct Segmenter {
    seq: u8,
    /// the control field of the frames it sends: UNCONFIRMED_USER_DATA from that side
    control: u8,
}

impl Default for Segmenter {
    /// The segmenter of a master
    fn default() -> Self {
        Self::new(MASTER_USER_DATA)
    }
}

impl Segmenter {
    /// The segmenter of the side whose UNCONFIRMED_USER_DATA has `control`
    pub(crate) fn new(control: u8) -> Self {
        Self { seq: 0, control }
    }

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
                self.control,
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

/// The fragments a core sends, reassembled from its segments. A core sends one fragment at a
/// time, from whichever of its stations, numbering its segments in one sequence for the session
#[derive(Default)]
pub(crate) struct Reassembly {
    fragment: Vec<u8>,
    /// the source and destination of the fragment open, if one is: its first segment was sent,
    /// and its last wasn't
    open: Option<(u16, u16)>,
    /// the sequence of the last segment the core numbered in the session, if any
    last: Option<u8>,
}

impl Reassembly {
    /// Add the segment `frame` carries, returning the fragment it completes, if it does.
    /// ORACLE: a fragment's first segment has FIR, a new fragment doesn't begin before the last
    /// one ends, every segment of a fragment has its first segment's source and destination, and
    /// each segment has the sequence after the last one the core numbered in the session, sent
    /// or abandoned. Numbering across fragments is the
    /// core's rule, not the standard's: IEEE 1815-2012 lets a fragment's first segment have any
    /// sequence
    pub(crate) fn push(&mut self, frame: &Frame) -> Option<Vec<u8>> {
        let data = self.check(frame);
        self.fragment.extend_from_slice(data);
        if self.open.is_some() {
            return None;
        }
        Some(std::mem::take(&mut self.fragment))
    }

    /// The core abandoned the transmission of `frame`, whose segment it numbered but didn't
    /// send, checked as [`Self::push`] checks one it sends. Returns the part of the fragment
    /// the core had begun to send, with that segment's data, and closes it
    pub(crate) fn abandon(&mut self, frame: &Frame) -> Vec<u8> {
        let data = self.check(frame);
        self.open = None;
        let mut begun = std::mem::take(&mut self.fragment);
        begun.extend_from_slice(data);
        begun
    }

    /// The core abandoned the fragment open, if one is to `destination`, or to anywhere if it's
    /// `None`, after the last segment it sent. Returns where the fragment went and the part the
    /// core had sent, and closes it
    pub(crate) fn close(&mut self, destination: Option<u16>) -> Option<(u16, Vec<u8>)> {
        let (_, to) = self.open?;
        if destination.is_some_and(|x| x != to) {
            return None;
        }
        self.open = None;
        Some((to, std::mem::take(&mut self.fragment)))
    }

    /// Check the segment `frame` carries and take its sequence and FIN, returning its data
    fn check<'a>(&mut self, frame: &'a Frame) -> &'a [u8] {
        let (&header, data) = frame
            .data
            .split_first()
            .expect("a segment without a transport header");
        let seq = header & SEQUENCE;
        if let Some(last) = self.last {
            let next = (last + 1) & SEQUENCE;
            assert_eq!(seq, next, "a segment out of sequence: {seq} after {last}");
        }
        self.last = Some(seq);
        let addresses = (frame.source, frame.destination);
        match self.open {
            Some(open) => {
                assert_eq!(
                    header & FIR,
                    0,
                    "a fragment begins before the last one ends"
                );
                assert_eq!(
                    addresses, open,
                    "a segment with other addresses than its fragment's first"
                );
            }
            None => assert_ne!(header & FIR, 0, "a fragment begins without FIR"),
        }
        self.open = (header & FIN == 0).then_some(addresses);
        data
    }
}
