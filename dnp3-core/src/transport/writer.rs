// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::num::{NonZeroU16, NonZeroUsize};

use scursor::WriteCursor;

use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::ParsedFragment;
use crate::decode::{AppDecodeLevel, DecodeLevel, LinkDecodeLevel};
use crate::driver::PhysAddr;
use crate::link::constant::{LINK_HEADER_LENGTH, MAX_APP_BYTES_PER_FRAME, MAX_LINK_FRAME_LENGTH};
use crate::link::display::LinkDisplay;
use crate::link::error::{LinkFault, LogicError};
use crate::link::format::{format_data_frame, format_header_only, FrameData, Payload};
use crate::link::header::Header as LinkHeader;
use crate::link::{EndpointAddress, LinkRole};
use crate::transport::display::SegmentDisplay;
use crate::transport::header::Header;
use crate::transport::sequence::Sequence;
use crate::transport::Outbound;

/// where a segment falls in its fragment
#[derive(Copy, Clone)]
pub(crate) struct Position {
    pub(crate) first: bool,
    pub(crate) last: bool,
}

/// Format one segment of a fragment as an unconfirmed user data frame from `local` to
/// `destination`, taking the next sequence number from `seq`
pub(crate) fn format_segment<'a>(
    role: LinkRole,
    local: EndpointAddress,
    destination: EndpointAddress,
    seq: &mut Sequence,
    position: Position,
    chunk: &[u8],
    cursor: &'a mut WriteCursor,
) -> Result<(Header, FrameData<'a>), LinkFault> {
    let header = Header::new(position.last, position.first, seq.increment());
    let link_header =
        LinkHeader::unconfirmed_user_data(role.dir_bit(), destination.wrap(), local.wrap());
    let data = format_data_frame(link_header, Payload::new(header.to_u8(), chunk), cursor)?;
    Ok((header, data))
}

/// The link frames that carry `fragment` from `source` in `role` to `destination`, as unconfirmed
/// user data numbered from `seq`, as a peer sends them
#[cfg(test)]
pub(crate) fn fragment_frames(
    role: LinkRole,
    source: EndpointAddress,
    destination: EndpointAddress,
    seq: &mut Sequence,
    fragment: &[u8],
) -> Vec<u8> {
    let mut segments: Vec<&[u8]> =
        crate::util::chunks::<_, MAX_APP_BYTES_PER_FRAME>(fragment).collect();
    // an empty fragment still takes a segment
    if segments.is_empty() {
        segments.push(&[]);
    }
    let last = segments.len().saturating_sub(1);
    let mut frames = Vec::new();
    for (index, chunk) in segments.into_iter().enumerate() {
        let mut buffer = [0; MAX_LINK_FRAME_LENGTH];
        let mut cursor = WriteCursor::new(&mut buffer);
        let position = Position {
            first: index == 0,
            last: index == last,
        };
        let (_, data) =
            format_segment(role, source, destination, seq, position, chunk, &mut cursor).unwrap();
        frames.extend_from_slice(data.frame);
    }
    frames
}

/// Bytes to write and where they go
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Chunk<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) destination: PhysAddr,
}

impl<'a> Chunk<'a> {
    /// The bytes to write
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Where they go: a UDP peer, or [`PhysAddr::NONE`] on a connection with one peer
    pub fn destination(&self) -> PhysAddr {
        self.destination
    }
}

/// Where the transmission of one staged fragment, or of a link status request, has got
///
/// The owner of the transmission keeps this beside it and passes both to [`FrameFormatter`] for
/// every span, until the last span is written or the transmission is dropped.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Transmission {
    /// the next byte of the fragment to format; 0 is the start
    Next(usize),
    /// `len` bytes are formatted in the formatter's buffer and not yet written; the fragment
    /// continues at `next`, or this span ends it
    Ready {
        len: NonZeroU16,
        next: Option<NonZeroUsize>,
    },
}

impl Transmission {
    /// a transmission that hasn't formatted anything yet
    pub(crate) const START: Self = Self::Next(0);

    /// The transmission once the span that is ready is written: where it continues, or `None`
    /// once that span ended it
    pub(crate) fn written(self) -> Option<Self> {
        match self {
            Self::Ready { next, .. } => next.map(|next| Self::Next(next.get())),
            // nothing was ready, so nothing moves
            Self::Next(_) => Some(self),
        }
    }
}

/// What [`FrameFormatter::format`] formatted, for the log
pub(crate) enum Formatted<'a> {
    /// a segment of the fragment: `chunk` with the transport header `header`, in a frame with the
    /// link header `link`
    Segment {
        header: Header,
        chunk: &'a [u8],
        link: LinkHeader,
    },
    /// a frame without data, with the link header `link`
    HeaderOnly(LinkHeader),
}

/// Formats the spans of link frames that carry a fragment, or a link status request, from the
/// source each is given, into its buffer, one span at a time
///
/// A span is formatted once, taking the next transport sequence number for each data frame it
/// holds, and offered unchanged until it's written. So a write that is interrupted and repeated
/// sends the same bytes, and no sequence number is used twice. One is skipped only when a span
/// formatted but not written is dropped with its transmission, as when the master removes the
/// association it's for. Today a span is one frame.
///
/// It keeps nothing about a transmission: [`Transmission`] says where one has got.
pub(crate) struct FrameFormatter {
    role: LinkRole,
    seq: Sequence,
    buffer: [u8; MAX_LINK_FRAME_LENGTH],
}

impl FrameFormatter {
    pub(crate) fn new(role: LinkRole) -> Self {
        Self {
            role,
            seq: Sequence::default(),
            buffer: [0; MAX_LINK_FRAME_LENGTH],
        }
    }

    /// Have the next span of `outbound` from `source` ready to write, logging at `level` what
    /// that formats, and return its length
    ///
    /// The fragment is logged when its first span is formatted. A span offered again isn't logged
    /// again.
    pub(crate) fn prepare(
        &mut self,
        tx: &mut Transmission,
        source: EndpointAddress,
        outbound: Outbound<'_>,
        level: DecodeLevel,
    ) -> Result<NonZeroU16, LinkFault> {
        if let (Transmission::START, Outbound::Fragment { bytes, .. }) = (*tx, outbound) {
            log_fragment(level.application, bytes);
        }
        let (len, formatted) = self.format(tx, source, outbound)?;
        match formatted {
            None => {}
            Some(Formatted::Segment {
                header,
                chunk,
                link,
            }) => {
                if level.transport.enabled() {
                    info!(
                        "TRANSPORT TX - {}",
                        SegmentDisplay::new(header, chunk, level.transport)
                    );
                }
                self.log_frame(link, len, level.link);
            }
            Some(Formatted::HeaderOnly(link)) => self.log_frame(link, len, level.link),
        }
        Ok(len)
    }

    /// Have the next span of `outbound` from `source` ready to write unless `tx` says one is,
    /// returning its length and what was formatted, if anything
    pub(crate) fn format<'a>(
        &mut self,
        tx: &mut Transmission,
        source: EndpointAddress,
        outbound: Outbound<'a>,
    ) -> Result<(NonZeroU16, Option<Formatted<'a>>), LinkFault> {
        let offset = match *tx {
            Transmission::Ready { len, .. } => return Ok((len, None)),
            Transmission::Next(offset) => offset,
        };
        let (len, next, formatted) = match outbound {
            Outbound::Fragment { destination, bytes } => {
                self.format_segment(source, destination.link, bytes, offset)?
            }
            Outbound::LinkStatusRequest { destination } => {
                let header =
                    LinkHeader::request_link_status(self.role.dir_bit(), destination.link, source);
                let mut writer = WriteCursor::new(&mut self.buffer);
                let len = frame_len(format_header_only(header, &mut writer)?.frame)?;
                (len, None, Formatted::HeaderOnly(header))
            }
        };
        *tx = Transmission::Ready { len, next };
        Ok((len, Some(formatted)))
    }

    /// Format the segment of `fragment` that starts at byte `offset`, returning its frame's
    /// length and where the fragment continues
    fn format_segment<'a>(
        &mut self,
        source: EndpointAddress,
        destination: EndpointAddress,
        fragment: &'a [u8],
        offset: usize,
    ) -> Result<(NonZeroU16, Option<NonZeroUsize>, Formatted<'a>), LinkFault> {
        let rest = fragment.get(offset..).unwrap_or_default();
        let (chunk, after) = rest
            .split_at_checked(MAX_APP_BYTES_PER_FRAME)
            .unwrap_or((rest, &[]));
        let position = Position {
            first: offset == 0,
            last: after.is_empty(),
        };
        // a segment with more after it is full, so the next offset isn't 0
        let next = NonZeroUsize::new(offset.saturating_add(chunk.len())).filter(|_| !position.last);
        let mut writer = WriteCursor::new(&mut self.buffer);
        let (header, data) = format_segment(
            self.role,
            source,
            destination,
            &mut self.seq,
            position,
            chunk,
            &mut writer,
        )?;
        let link = data.header();
        let len = frame_len(data.frame)?;
        Ok((
            len,
            next,
            Formatted::Segment {
                header,
                chunk,
                link,
            },
        ))
    }

    /// The `len` bytes formatted last
    pub(crate) fn bytes(&self, len: NonZeroU16) -> &[u8] {
        self.buffer
            .get(..usize::from(len.get()))
            .unwrap_or_default()
    }

    /// The transport sequence number the next data frame takes
    #[cfg(test)]
    pub(crate) fn next_seq(&self) -> u8 {
        self.seq.value()
    }

    /// Start the sequence over, between communication sessions
    pub(crate) fn reset(&mut self) {
        self.seq.reset();
    }

    fn log_frame(&self, header: LinkHeader, len: NonZeroU16, level: LinkDecodeLevel) {
        if level.enabled() {
            let payload = self
                .bytes(len)
                .get(LINK_HEADER_LENGTH..)
                .unwrap_or_default();
            info!("LINK TX - {}", LinkDisplay::new(header, payload, level));
        }
    }
}

/// The length of a frame formatted into the 292-byte buffer, which always fits and is never empty
fn frame_len(frame: &[u8]) -> Result<NonZeroU16, LogicError> {
    u16::try_from(frame.len())
        .ok()
        .and_then(NonZeroU16::new)
        .ok_or(LogicError::Size)
}

/// Log a fragment that is about to be sent at `level`
fn log_fragment(level: AppDecodeLevel, fragment: &[u8]) {
    if level.enabled() {
        match ParsedFragment::parse(ParseOptions::parse_everything(), fragment) {
            Ok(parsed) => info!("APP TX - {}", parsed.display(level)),
            Err(err) => error!("error decoding transmitted fragment: {err}"),
        }
    }
}
