// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use scursor::WriteCursor;

use crate::decode::{CoreDecodeLevel, DecodeLevel, LinkDecodeLevel};
use crate::link::constant::{LINK_HEADER_LENGTH, MAX_APP_BYTES_PER_FRAME, MAX_LINK_FRAME_LENGTH};
use crate::link::display::LinkDisplay;
use crate::link::error::{LinkFault, LogicError};
use crate::link::format::{format_data_frame, format_header_only, FrameData, Payload};
use crate::link::header::Header as LinkHeader;
use crate::link::{EndpointAddress, LinkRole};
use crate::phys::{PhysAddr, PhysLayer};
use crate::transport::real::display::SegmentDisplay;
use crate::transport::real::header::Header;
use crate::transport::real::sequence::Sequence;
use crate::transport::{log_fragment, FragmentAddr, Outbound, TransportWrite};
use crate::util::end::EndReason;

pub(crate) struct Writer {
    role: LinkRole,
    local_address: EndpointAddress,
    seq: Sequence,
    buffer: [u8; MAX_LINK_FRAME_LENGTH],
}

impl Writer {
    pub(crate) fn new(role: LinkRole, local_address: EndpointAddress) -> Self {
        Self {
            role,
            local_address,
            seq: Sequence::default(),
            buffer: [0; MAX_LINK_FRAME_LENGTH],
        }
    }
}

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

/// A frame and where it goes
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chunk<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) destination: PhysAddr,
}

/// Formats a fragment, or a link status request, into link frames one at a time, and holds each
/// frame until it's written
///
/// A frame is formatted once, taking the next transport sequence number if it carries data, and
/// offered unchanged until it's written. So a write that is interrupted and repeated sends the
/// same bytes, and no sequence number is skipped or used twice.
///
/// The caller owns the fragment and passes the same one for every frame of it, until the last
/// frame is written or the transmission is abandoned.
pub(crate) struct FrameWriter {
    role: LinkRole,
    local: EndpointAddress,
    seq: Sequence,
    buffer: [u8; MAX_LINK_FRAME_LENGTH],
    cursor: Option<Cursor>,
}

/// How far a transmission has got
#[derive(Copy, Clone)]
struct Cursor {
    /// where the transmission goes, as it was when its first frame was formatted
    destination: FragmentAddr,
    /// how many bytes of the fragment the frames formatted so far carry. A response buffer can be
    /// configured larger than 64 KiB, and a `u16` wouldn't make the cursor any smaller
    offset: u32,
    /// the length of the frame in the buffer, or 0 if the next frame isn't formatted yet
    frame_len: u16,
    /// whether the frame in the buffer ends the transmission
    last: bool,
}

impl Cursor {
    fn start(destination: FragmentAddr) -> Self {
        Self {
            destination,
            offset: 0,
            frame_len: 0,
            last: false,
        }
    }
}

/// What [`FrameWriter`] did so that a frame is ready to write
pub(crate) enum Prepared<'a> {
    /// nothing: the frame formatted before wasn't written yet
    Again,
    /// formatted the next segment of the fragment: `chunk` with the transport header `header`, in
    /// a frame with the link header `link`
    Segment {
        header: Header,
        chunk: &'a [u8],
        link: LinkHeader,
    },
    /// formatted a frame without data, with the link header `link`
    HeaderOnly(LinkHeader),
}

impl FrameWriter {
    pub(crate) fn new(role: LinkRole, local: EndpointAddress) -> Self {
        Self {
            role,
            local,
            seq: Sequence::default(),
            buffer: [0; MAX_LINK_FRAME_LENGTH],
            cursor: None,
        }
    }

    /// Have the next frame of `outbound` ready to write, logging at `level` what that formats
    ///
    /// The fragment is logged when its first frame is formatted. A frame offered again isn't
    /// logged again.
    pub(crate) fn prepare(
        &mut self,
        outbound: Outbound<'_>,
        level: CoreDecodeLevel,
    ) -> Result<(), LinkFault> {
        let prepared = match outbound {
            Outbound::Fragment { destination, bytes } => {
                if self.cursor.is_none() {
                    log_fragment(level.application, bytes);
                }
                self.prepare_segment(destination, bytes)?
            }
            Outbound::LinkStatusRequest { destination } => {
                self.prepare_link_status_request(destination)?
            }
        };
        match prepared {
            Prepared::Again => {}
            Prepared::Segment {
                header,
                chunk,
                link,
            } => {
                if level.transport.enabled() {
                    tracing::info!(
                        "TRANSPORT TX - {}",
                        SegmentDisplay::new(header, chunk, level.transport)
                    );
                }
                self.log_frame(link, level.link);
            }
            Prepared::HeaderOnly(link) => self.log_frame(link, level.link),
        }
        Ok(())
    }

    /// Have the next frame of `fragment` ready to write. The first frame sets where the fragment
    /// goes, so `destination` is ignored for the frames after it
    pub(crate) fn prepare_segment<'a>(
        &mut self,
        destination: FragmentAddr,
        fragment: &'a [u8],
    ) -> Result<Prepared<'a>, LinkFault> {
        let cursor = self.cursor.unwrap_or(Cursor::start(destination));
        if cursor.frame_len != 0 {
            return Ok(Prepared::Again);
        }
        let start = usize::try_from(cursor.offset).map_err(|_| LogicError::Size)?;
        let rest = fragment.get(start..).unwrap_or_default();
        let (chunk, after) = rest
            .split_at_checked(MAX_APP_BYTES_PER_FRAME)
            .unwrap_or((rest, &[]));
        // checked before the frame takes a sequence number
        let offset =
            u32::try_from(start.saturating_add(chunk.len())).map_err(|_| LogicError::Size)?;
        let position = Position {
            first: cursor.offset == 0,
            last: after.is_empty(),
        };
        let mut writer = WriteCursor::new(&mut self.buffer);
        let (header, data) = format_segment(
            self.role,
            self.local,
            cursor.destination.link,
            &mut self.seq,
            position,
            chunk,
            &mut writer,
        )?;
        let link = data.header();
        self.cursor = Some(Cursor {
            offset,
            frame_len: frame_len(data.frame)?,
            last: position.last,
            ..cursor
        });
        Ok(Prepared::Segment {
            header,
            chunk,
            link,
        })
    }

    /// Have a link status request to `destination` ready to write
    pub(crate) fn prepare_link_status_request(
        &mut self,
        destination: FragmentAddr,
    ) -> Result<Prepared<'static>, LinkFault> {
        let cursor = self.cursor.unwrap_or(Cursor::start(destination));
        if cursor.frame_len != 0 {
            return Ok(Prepared::Again);
        }
        let header = LinkHeader::request_link_status(
            self.role.dir_bit(),
            cursor.destination.link,
            self.local,
        );
        let mut writer = WriteCursor::new(&mut self.buffer);
        let frame_len = frame_len(format_header_only(header, &mut writer)?.frame)?;
        self.cursor = Some(Cursor {
            frame_len,
            last: true,
            ..cursor
        });
        Ok(Prepared::HeaderOnly(header))
    }

    /// The frame ready to write, and where it goes: empty if none is
    pub(crate) fn frame(&self) -> Chunk<'_> {
        let (len, destination) = self
            .cursor
            .map_or((0, PhysAddr::NONE), |x| (x.frame_len, x.destination.phys));
        Chunk {
            bytes: self.buffer.get(..usize::from(len)).unwrap_or_default(),
            destination,
        }
    }

    /// Retire the frame that was ready, now that it's written, returning true if it ended the
    /// transmission
    pub(crate) fn written(&mut self) -> bool {
        let Some(cursor) = &mut self.cursor else {
            return false;
        };
        if cursor.frame_len == 0 {
            return false;
        }
        if cursor.last {
            self.cursor = None;
            return true;
        }
        cursor.frame_len = 0;
        false
    }

    /// Drop the transmission in progress, keeping the sequence number
    pub(crate) fn abandon(&mut self) {
        self.cursor = None;
    }

    /// Drop the transmission in progress and start the sequence over, between communication
    /// sessions
    pub(crate) fn reset(&mut self) {
        self.cursor = None;
        self.seq.reset();
    }

    fn log_frame(&self, header: LinkHeader, level: LinkDecodeLevel) {
        if level.enabled() {
            let payload = self
                .frame()
                .bytes
                .get(LINK_HEADER_LENGTH..)
                .unwrap_or_default();
            tracing::info!("LINK TX - {}", LinkDisplay::new(header, payload, level));
        }
    }
}

/// The length of a frame formatted into the 292-byte buffer, which always fits
fn frame_len(frame: &[u8]) -> Result<u16, LogicError> {
    u16::try_from(frame.len()).map_err(|_| LogicError::Size)
}

impl TransportWrite for Writer {
    fn reset(&mut self) {
        self.seq.reset();
    }

    async fn write(
        &mut self,
        io: &mut PhysLayer,
        level: DecodeLevel,
        destination: FragmentAddr,
        fragment: &[u8],
    ) -> Result<(), EndReason> {
        let mut chunks = crate::util::chunks::<_, { MAX_APP_BYTES_PER_FRAME }>(fragment).peekable();

        let mut first = true;
        while let Some(chunk) = chunks.next() {
            let mut cursor = WriteCursor::new(&mut self.buffer);
            let last = chunks.peek().is_none();
            let (header, data) = format_segment(
                self.role,
                self.local_address,
                destination.link,
                &mut self.seq,
                Position { first, last },
                chunk,
                &mut cursor,
            )?;
            first = false;
            if level.transport.enabled() {
                tracing::info!(
                    "TRANSPORT TX - {}",
                    SegmentDisplay::new(header, chunk, level.transport)
                );
            }
            if level.link.enabled() {
                tracing::info!("LINK TX - {}", data.to_link_display(level.link));
            }
            io.write(data.frame, destination.phys, level.physical)
                .await?;
        }

        Ok(())
    }

    async fn write_link_status_request(
        &mut self,
        io: &mut PhysLayer,
        destination: FragmentAddr,
        level: DecodeLevel,
    ) -> Result<(), EndReason> {
        let mut cursor = WriteCursor::new(&mut self.buffer);
        let header = LinkHeader::request_link_status(
            self.role.dir_bit(),
            destination.link,
            self.local_address,
        );

        let data = format_header_only(header, &mut cursor).map_err(LinkFault::from)?;
        if level.link.enabled() {
            tracing::info!("LINK TX - {}", data.to_link_display(level.link));
        }
        io.write(data.frame, destination.phys, level.physical)
            .await?;

        Ok(())
    }
}
