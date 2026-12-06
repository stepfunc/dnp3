// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::boxed::Box;
use alloc::vec;
use core::cell::Cell;

use crate::decode::LinkDecodeLevel;
use crate::link::display::LinkDisplay;
use crate::link::error::{LinkFault, LogicError};
use crate::link::header::Header;
use crate::link::parser::{FramePayload, Parser};
use crate::link::{LinkConfig, LinkReadMode};
use crate::phys::PhysAddr;

use crate::link;
use scursor::ReadCursor;

/// The largest read for a fragment size: the frames that carry a fragment of this size
const fn max_read_size(fragment_size: usize) -> usize {
    // the link frames needed to carry a fragment of this size, and at least one
    let num_frames =
        crate::util::div_ceil::<{ link::constant::MAX_APP_BYTES_PER_FRAME }>(fragment_size);
    let num_frames = if num_frames == 0 { 1 } else { num_frames };

    // we add 1 to this number so a UDP connection can detect under-sized reads
    num_frames
        .saturating_mul(link::constant::MAX_LINK_FRAME_LENGTH)
        .saturating_add(1)
}

/// The most bytes of an incomplete frame a stream leaves unread between reads
const MAX_INCOMPLETE_FRAME: usize = link::constant::MAX_LINK_FRAME_LENGTH - 1;

/// The read buffer for a read mode and fragment size
///
/// A datagram reader discards what it can't parse before each read. A stream reader keeps an
/// incomplete frame, and still has room for the largest read after it.
const fn read_buffer_size(read_mode: LinkReadMode, fragment_size: usize) -> usize {
    let read_size = max_read_size(fragment_size);
    match read_mode {
        LinkReadMode::Datagram => read_size,
        LinkReadMode::Stream => read_size.saturating_add(MAX_INCOMPLETE_FRAME),
    }
}

pub(crate) struct Reader {
    read_mode: LinkReadMode,
    parser: Parser,
    buffer: ReadBuffer,
    /// where the data in `buffer` came from, for datagrams that contain more than one frame
    addr: PhysAddr,
}

/// Bytes read from the physical layer: `begin..end` is unread, and `begin <= end <= buffer.len()`
struct ReadBuffer {
    begin: usize,
    end: usize,
    buffer: Box<[u8]>,
}

impl ReadBuffer {
    fn new(buffer_size: usize) -> Self {
        Self {
            begin: 0,
            end: 0,
            buffer: vec![0; buffer_size].into_boxed_slice(),
        }
    }
    /// move the unread bytes to the start of the buffer
    fn shift_unread_bytes(&mut self) -> Result<(), LogicError> {
        if self.begin > self.end || self.end > self.buffer.len() {
            return Err(LogicError::Size);
        }
        // front to back, so each byte is read before the copy overwrites it
        let cells = Cell::from_mut(&mut *self.buffer).as_slice_of_cells();
        let unread = cells.get(self.begin..self.end).unwrap_or_default();
        for (dest, src) in cells.iter().zip(unread) {
            dest.set(src.get());
        }
        self.end = self.num_bytes_unread();
        self.begin = 0;
        Ok(())
    }

    fn writable(&mut self) -> Result<&mut [u8], LogicError> {
        self.buffer.get_mut(self.end..).ok_or(LogicError::Size)
    }

    fn readable(&self) -> Result<&[u8], LogicError> {
        self.buffer
            .get(self.begin..self.end)
            .ok_or(LogicError::Size)
    }

    fn advance_write(&mut self, count: usize) -> Result<(), LogicError> {
        self.end = self
            .end
            .checked_add(count)
            .filter(|end| *end <= self.buffer.len())
            .ok_or(LogicError::Size)?;
        Ok(())
    }

    fn advance_read(&mut self, count: usize) -> Result<(), LogicError> {
        self.begin = self
            .begin
            .checked_add(count)
            .filter(|begin| *begin <= self.end)
            .ok_or(LogicError::Size)?;
        Ok(())
    }

    fn is_full(&self) -> bool {
        self.end == self.buffer.len()
    }

    fn reset(&mut self) {
        self.begin = 0;
        self.end = 0;
    }

    fn num_bytes_unread(&self) -> usize {
        self.end.saturating_sub(self.begin)
    }
}

impl Reader {
    pub(crate) fn new(link_config: LinkConfig, max_fragment_size: usize) -> Self {
        let buffer_size = read_buffer_size(link_config.read_mode, max_fragment_size);

        Self {
            read_mode: link_config.read_mode,
            parser: Parser::new(link_config.error_mode),
            buffer: ReadBuffer::new(buffer_size),
            addr: PhysAddr::NONE,
        }
    }

    /// Forget the bytes read and where they came from, starting the buffer over holding `header`
    /// if there is one, as if it had been read from no particular source
    pub(crate) fn reset(&mut self, header: Option<&[u8; link::constant::LINK_HEADER_LENGTH]>) {
        self.buffer.reset();
        self.addr = PhysAddr::NONE;
        if let Some(header) = header {
            let space = self.buffer.buffer.iter_mut();
            // the buffer holds at least one frame, so all of the header fits
            self.buffer.end = space.zip(header).map(|(dest, src)| *dest = *src).count();
        }
    }

    /// Parse the data in the buffer, and report what happened
    #[cfg_attr(all(test, dnp3_no_panic), no_panic::no_panic)]
    pub(crate) fn step(&mut self, payload: &mut FramePayload) -> Result<Step, LinkFault> {
        // how much data is currently in the buffer?
        let length = self.buffer.num_bytes_unread();

        if length == 0 {
            self.buffer.reset();
            return Ok(Step::NeedData);
        }

        // the readable portion of the buffer
        let mut cursor = ReadCursor::new(self.buffer.readable()?);
        let result = self.parser.parse(&mut cursor, payload)?;
        let consumed = cursor.position();
        self.buffer.advance_read(consumed)?;
        match result {
            Some(header) => Ok(Step::Frame(header)),
            // the parser can't make progress without more bytes
            None => {
                if self.read_mode == LinkReadMode::Datagram {
                    // the datagram didn't contain a complete frame
                    self.buffer.reset();
                    Ok(Step::PartialDatagram(length))
                } else {
                    Ok(Step::NeedData)
                }
            }
        }
    }

    /// The space to read more bytes into
    ///
    /// A datagram socket truncates a datagram that doesn't fit, so before each of its reads the
    /// unread bytes move to the start of the buffer, lending it all the rest. That always has room
    /// for the largest read: a stream parser leaves at most one incomplete frame unread, and a
    /// datagram parser nothing. A stream takes what fits, so they move only once the buffer is
    /// full.
    #[cfg_attr(all(test, dnp3_no_panic), no_panic::no_panic)]
    pub(crate) fn read_space(&mut self, datagram_socket: bool) -> Result<&mut [u8], LogicError> {
        if datagram_socket || self.buffer.is_full() {
            self.buffer.shift_unread_bytes()?;
        }
        self.buffer.writable()
    }

    /// The space the last [`Self::read_space`] lent, without moving the unread bytes again
    pub(crate) fn space(&mut self) -> &mut [u8] {
        self.buffer.writable().unwrap_or_default()
    }

    /// Record that `count` bytes from `source` were read into [`Self::read_space`]
    ///
    /// Reading nothing changes nothing. A count larger than the space is rejected, leaving the
    /// unread bytes and their source as they were.
    #[cfg_attr(all(test, dnp3_no_panic), no_panic::no_panic)]
    pub(crate) fn received(&mut self, count: usize, source: PhysAddr) -> Result<(), LogicError> {
        if count == 0 {
            return Ok(());
        }
        self.buffer.advance_write(count)?;
        self.addr = source;
        Ok(())
    }

    /// Where the last bytes read came from, which is where the frames [`Self::step`] finds came
    /// from
    pub(crate) fn source(&self) -> PhysAddr {
        self.addr
    }
}

/// What [`Reader::step`] did with the data in the buffer
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    /// a complete frame
    Frame(Header),
    /// more data is needed to make progress
    NeedData,
    /// a datagram of this length held no complete frame, so it was discarded
    PartialDatagram(usize),
}

// The receive step raises the frame reader's diagnostics, which keep this module as their target

/// Log a frame [`Reader::step`] found
pub(crate) fn log_frame(header: Header, payload: &[u8], level: LinkDecodeLevel) {
    if level.enabled() {
        tracing::info!("LINK RX - {}", LinkDisplay::new(header, payload, level));
    }
}

/// Log a datagram that [`Reader::step`] discarded
pub(crate) fn log_partial_datagram(length: usize) {
    tracing::warn!("Partial datagram of length {length} did not contain a full link-layer frame. Resetting link-layer parser.");
}

#[cfg(test)]
mod tests {
    use core::net::SocketAddr;

    use super::*;
    use crate::decode::PhysDecodeLevel;
    use crate::link::error::{FrameError, ParseError};
    use crate::link::header::AnyAddress;
    use crate::link::test_data::{
        TestFrame, ACK, CONFIRM_USER_DATA, MULTI_BLOCK_USER_DATA, RESET_LINK, UNCONFIRMED_USER_DATA,
    };
    use crate::link::LinkErrorMode;
    use crate::phys::udp::UdpLayer;
    use crate::phys::PhysLayer;
    use crate::util::test_support::WallClockBound;

    #[test]
    fn read_buffer_rejects_advances_past_its_bounds() {
        let mut buffer = ReadBuffer::new(4);

        assert_eq!(buffer.advance_write(5), Err(LogicError::Size));
        assert_eq!((buffer.begin, buffer.end), (0, 0));

        buffer.advance_write(3).unwrap();
        assert_eq!(buffer.advance_read(4), Err(LogicError::Size));
        assert_eq!((buffer.begin, buffer.end), (0, 3));

        buffer.advance_read(3).unwrap();
        assert_eq!(buffer.num_bytes_unread(), 0);
    }

    async fn bound() -> (PhysLayer, SocketAddr) {
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let local = socket.local_addr().unwrap();
        (PhysLayer::udp(UdpLayer::bound(socket)), local)
    }

    async fn sender() -> (tokio::net::UdpSocket, PhysAddr) {
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = PhysAddr::from(socket.local_addr().unwrap());
        (socket, addr)
    }

    /// Read from the UDP socket `io` until the reader finds a frame, as the transport receiver
    /// does, returning it and where it came from
    async fn read_frame(
        reader: &mut Reader,
        io: &mut PhysLayer,
        payload: &mut FramePayload,
    ) -> (Header, PhysAddr) {
        loop {
            if let Step::Frame(header) = reader.step(payload).unwrap() {
                return (header, reader.source());
            }
            let space = reader.read_space(true).unwrap();
            let (count, source) = io.read(space, PhysDecodeLevel::Nothing).await.unwrap();
            reader.received(count, source).unwrap();
        }
    }

    async fn read(reader: &mut Reader, io: &mut PhysLayer) -> (Header, PhysAddr) {
        read_frame(reader, io, &mut FramePayload::new()).await
    }

    fn datagram_reader() -> Reader {
        Reader::new(LinkConfig::datagram(LinkErrorMode::Discard), 2048)
    }

    /// The read of a datagram larger than the buffer returns the bytes that fit on most platforms,
    /// so the whole frames before the cut are read and the cut one is discarded. Windows fails
    /// the read instead, so the whole datagram is discarded. Either way the next one is read.
    #[tokio::test]
    async fn oversized_datagram_is_truncated_or_discarded_and_the_next_one_is_read() {
        crate::util::test_support::watchdog(async {
            let (mut io, local) = bound().await;
            let (sender, addr) = sender().await;
            let mut reader = datagram_reader();
            let full: Vec<Frame> = (0..9).map(|fill| full_frame(fill).1).collect();
            let oversized: Vec<u8> = [ACK.bytes.to_vec()]
                .into_iter()
                .chain((0..9).map(|fill| full_frame(fill).0))
                .collect::<Vec<_>>()
                .concat();
            // the read buffer ends inside the last frame
            let space = reader.read_space(true).unwrap().len();
            assert!(oversized.len() > space);
            assert!(oversized.len() - link::constant::MAX_LINK_FRAME_LENGTH < space);
            sender.send_to(&oversized, local).await.unwrap();
            sender.send_to(ACK.bytes, local).await.unwrap();

            let before_next: Vec<Frame> = if cfg!(windows) {
                Vec::new()
            } else {
                [frame(&ACK)]
                    .into_iter()
                    .chain(full.into_iter().take(8))
                    .collect()
            };
            for expected in before_next {
                assert_eq!(next_frame(&mut reader, &mut io).await, (expected, addr));
            }
            assert_eq!(next_frame(&mut reader, &mut io).await, (frame(&ACK), addr));
        })
        .await;
    }

    #[tokio::test]
    async fn later_datagram_from_another_sender_has_its_address() {
        let (mut io, local) = bound().await;
        let (first, first_addr) = sender().await;
        let (second, second_addr) = sender().await;
        first.send_to(RESET_LINK.bytes, local).await.unwrap();
        second.send_to(ACK.bytes, local).await.unwrap();

        let mut reader = datagram_reader();
        assert_eq!(
            read(&mut reader, &mut io).await,
            (RESET_LINK.header, first_addr)
        );
        assert_eq!(read(&mut reader, &mut io).await, (ACK.header, second_addr));
    }

    #[tokio::test]
    async fn partial_frame_is_not_joined_with_the_next_datagram() {
        let (mut io, local) = bound().await;
        let (first, first_addr) = sender().await;
        let (second, second_addr) = sender().await;
        let partial = ACK.bytes.get(..4).unwrap();
        first
            .send_to(&[RESET_LINK.bytes, partial].concat(), local)
            .await
            .unwrap();
        second.send_to(ACK.bytes, local).await.unwrap();

        let mut reader = datagram_reader();
        assert_eq!(
            read(&mut reader, &mut io).await,
            (RESET_LINK.header, first_addr)
        );
        assert_eq!(read(&mut reader, &mut io).await, (ACK.header, second_addr));
    }

    #[tokio::test]
    async fn frames_from_one_datagram_keep_the_sender_address() {
        let (mut io, local) = bound().await;
        let (sender, addr) = sender().await;
        sender
            .send_to(&[RESET_LINK.bytes, ACK.bytes].concat(), local)
            .await
            .unwrap();

        let mut reader = datagram_reader();
        assert_eq!(read(&mut reader, &mut io).await, (RESET_LINK.header, addr));
        assert_eq!(read(&mut reader, &mut io).await, (ACK.header, addr));
    }

    /// a frame's header and payload
    type Frame = (Header, Vec<u8>);

    fn frame(frame: &TestFrame) -> Frame {
        (frame.header, frame.payload.to_vec())
    }

    /// read `chunk` into the reader
    fn load(reader: &mut Reader, chunk: &[u8]) -> Result<(), LogicError> {
        let space = reader.read_space(false)?.get_mut(..chunk.len()).unwrap();
        for (dest, src) in space.iter_mut().zip(chunk) {
            *dest = *src;
        }
        reader.received(chunk.len(), PhysAddr::NONE)
    }

    /// read `chunk` into the reader, then step until it needs more data, adding the frames to
    /// `frames`
    fn feed(
        reader: &mut Reader,
        payload: &mut FramePayload,
        chunk: &[u8],
        frames: &mut Vec<Frame>,
    ) -> Result<(), LinkFault> {
        load(reader, chunk)?;
        loop {
            match reader.step(payload)? {
                Step::Frame(header) => frames.push((header, payload.get().to_vec())),
                Step::NeedData | Step::PartialDatagram(_) => return Ok(()),
            }
        }
    }

    /// the frames read from `chunks`, and the error that stopped the reader, if any
    fn receive(modes: LinkConfig, chunks: &[&[u8]]) -> (Vec<Frame>, Option<LinkFault>) {
        let mut reader = Reader::new(modes, 2048);
        let mut payload = FramePayload::new();
        let mut frames = Vec::new();
        for chunk in chunks {
            if let Err(err) = feed(&mut reader, &mut payload, chunk, &mut frames) {
                return (frames, Some(err));
            }
        }
        (frames, None)
    }

    /// `bytes` with the last one changed
    fn with_last_byte_flipped(bytes: &[u8]) -> Vec<u8> {
        let mut bytes = bytes.to_vec();
        *bytes.last_mut().unwrap() ^= 0xFF;
        bytes
    }

    /// corrupt input, and the error that closes the session on it in `Close` mode
    fn corruptions() -> Vec<(Vec<u8>, FrameError)> {
        let mut bad_length = RESET_LINK.bytes.to_vec();
        bad_length[2] = 4;
        let mut bad_middle_block_crc = MULTI_BLOCK_USER_DATA.bytes.to_vec();
        bad_middle_block_crc[45] ^= 0xFF;
        vec![
            (vec![0x06], FrameError::UnexpectedStart1(0x06)),
            (vec![0x05, 0x65], FrameError::UnexpectedStart2(0x65)),
            // a stray first start byte right before a frame
            (vec![0x05], FrameError::UnexpectedStart2(0x05)),
            // stray start bytes right before a frame
            (vec![0x05, 0x64], FrameError::BadHeaderCrc),
            (bad_length, FrameError::BadLength(4)),
            (
                with_last_byte_flipped(RESET_LINK.bytes),
                FrameError::BadHeaderCrc,
            ),
            (
                with_last_byte_flipped(CONFIRM_USER_DATA.bytes),
                FrameError::BadBodyCrc,
            ),
            (bad_middle_block_crc, FrameError::BadBodyCrc),
            // cut inside the header: the next frame's first bytes complete it
            (
                CONFIRM_USER_DATA.bytes[..6].to_vec(),
                FrameError::BadHeaderCrc,
            ),
            // cut after the header: the next frame's bytes are read as the body
            (
                CONFIRM_USER_DATA.bytes[..10].to_vec(),
                FrameError::BadBodyCrc,
            ),
            // cut inside the body: the next frame's bytes complete it
            (
                CONFIRM_USER_DATA.bytes[..15].to_vec(),
                FrameError::BadBodyCrc,
            ),
        ]
    }

    /// a valid frame, the corrupt input, then two more valid frames
    fn surround(corrupt: &[u8]) -> Vec<u8> {
        [
            RESET_LINK.bytes,
            corrupt,
            UNCONFIRMED_USER_DATA.bytes,
            ACK.bytes,
        ]
        .concat()
    }

    /// the input as one chunk, split in two at every position, and one byte at a time
    fn chunkings(input: &[u8]) -> Vec<Vec<&[u8]>> {
        let mut chunkings: Vec<Vec<&[u8]>> = (0..=input.len())
            .map(|n| {
                let (first, second) = input.split_at_checked(n).unwrap();
                vec![first, second]
            })
            .collect();
        chunkings.push(input.iter().map(core::slice::from_ref).collect());
        chunkings
    }

    #[test]
    fn discard_mode_recovers_the_frames_after_corrupt_input_however_it_arrives() {
        let expected = vec![
            frame(&RESET_LINK),
            frame(&UNCONFIRMED_USER_DATA),
            frame(&ACK),
        ];
        for (corrupt, _) in corruptions() {
            let input = surround(&corrupt);
            for chunks in chunkings(&input) {
                assert_eq!(
                    receive(LinkConfig::stream(LinkErrorMode::Discard), &chunks),
                    (expected.clone(), None),
                    "corrupt input {corrupt:02X?} read as {chunks:02X?}"
                );
            }
        }
    }

    #[test]
    fn discard_mode_recovers_the_frames_after_corrupt_input_in_one_datagram() {
        let expected = vec![
            frame(&RESET_LINK),
            frame(&UNCONFIRMED_USER_DATA),
            frame(&ACK),
        ];
        for (corrupt, _) in corruptions() {
            let input = surround(&corrupt);
            assert_eq!(
                receive(LinkConfig::datagram(LinkErrorMode::Discard), &[&input]),
                (expected.clone(), None),
                "corrupt input {corrupt:02X?}"
            );
        }
    }

    #[test]
    fn close_mode_fails_on_corrupt_input_after_the_frames_before_it() {
        for (corrupt, error) in corruptions() {
            let input = surround(&corrupt);
            for chunks in chunkings(&input) {
                assert_eq!(
                    receive(LinkConfig::stream(LinkErrorMode::Close), &chunks),
                    (
                        vec![frame(&RESET_LINK)],
                        Some(LinkFault::from(ParseError::BadFrame(error)))
                    ),
                    "corrupt input {corrupt:02X?} read as {chunks:02X?}"
                );
            }
        }
    }

    #[test]
    fn discard_mode_holds_frames_after_a_truncated_frame_until_its_length_arrives() {
        let mut reader = Reader::new(LinkConfig::stream(LinkErrorMode::Discard), 2048);
        let mut payload = FramePayload::new();
        let mut frames = Vec::new();

        // the truncated frame announces 17 bytes after its header, and only 12 follow it
        let truncated = &CONFIRM_USER_DATA.bytes[..12];
        let first = [truncated, ACK.bytes].concat();
        feed(&mut reader, &mut payload, &first, &mut frames).unwrap();
        assert_eq!(frames, []);
        feed(
            &mut reader,
            &mut payload,
            UNCONFIRMED_USER_DATA.bytes,
            &mut frames,
        )
        .unwrap();
        assert_eq!(frames, [frame(&ACK), frame(&UNCONFIRMED_USER_DATA)]);
    }

    #[test]
    fn only_a_datagram_reader_discards_an_incomplete_frame_and_reports_its_length() {
        let input = [RESET_LINK.bytes, &ACK.bytes[..4]].concat();
        let mut payload = FramePayload::new();

        let mut reader = Reader::new(LinkConfig::datagram(LinkErrorMode::Discard), 2048);
        load(&mut reader, &input).unwrap();
        assert_eq!(
            reader.step(&mut payload),
            Ok(Step::Frame(RESET_LINK.header))
        );
        assert_eq!(reader.step(&mut payload), Ok(Step::PartialDatagram(4)));
        assert_eq!(reader.step(&mut payload), Ok(Step::NeedData));
        // the rest of the frame, alone, is no frame either
        load(&mut reader, &ACK.bytes[4..]).unwrap();
        assert_eq!(reader.step(&mut payload), Ok(Step::PartialDatagram(6)));
        assert_eq!(reader.step(&mut payload), Ok(Step::NeedData));

        let mut reader = Reader::new(LinkConfig::stream(LinkErrorMode::Discard), 2048);
        load(&mut reader, &input).unwrap();
        assert_eq!(
            reader.step(&mut payload),
            Ok(Step::Frame(RESET_LINK.header))
        );
        assert_eq!(reader.step(&mut payload), Ok(Step::NeedData));
        assert_eq!(reader.step(&mut payload), Ok(Step::NeedData));
        load(&mut reader, &ACK.bytes[4..]).unwrap();
        assert_eq!(reader.step(&mut payload), Ok(Step::Frame(ACK.header)));
        assert_eq!(reader.step(&mut payload), Ok(Step::NeedData));
    }

    /// a frame carrying the most data a frame can, filled with `fill`
    fn full_frame(fill: u8) -> (Vec<u8>, Frame) {
        let header =
            Header::unconfirmed_user_data(true, AnyAddress::from(1), AnyAddress::from(1024));
        let data = [fill; link::constant::MAX_APP_BYTES_PER_FRAME];
        let bytes =
            link::test_data::data_frame(header, link::test_data::segment(true, true, 0), &data);
        assert_eq!(bytes.len(), link::constant::MAX_LINK_FRAME_LENGTH);
        (bytes, (header, [&[0xC0], &data[..]].concat()))
    }

    /// a UDP stream reader for the smallest fragment size, which one frame carries
    fn udp_stream_reader() -> Reader {
        Reader::new(
            LinkConfig::stream(LinkErrorMode::Discard),
            link::constant::MAX_APP_BYTES_PER_FRAME,
        )
    }

    /// the next frame, with its payload, and where it came from
    async fn next_frame(reader: &mut Reader, io: &mut PhysLayer) -> (Frame, PhysAddr) {
        let mut payload = FramePayload::new();
        let read = read_frame(reader, io, &mut payload);
        let (header, addr) = tokio::time::timeout(core::time::Duration::from_secs(1), read)
            .await
            .expect("no frame was read");
        ((header, payload.get().to_vec()), addr)
    }

    #[tokio::test]
    async fn udp_stream_datagram_that_completes_a_buffered_frame_is_not_truncated() {
        let (mut io, local) = bound().await;
        let (sender, addr) = sender().await;
        let (full, full_frame) = full_frame(0xAA);
        let (start, end) = full.split_at_checked(283).unwrap();
        sender
            .send_to(&[ACK.bytes, start].concat(), local)
            .await
            .unwrap();
        sender
            .send_to(&[end, ACK.bytes].concat(), local)
            .await
            .unwrap();

        let mut reader = udp_stream_reader();
        assert_eq!(next_frame(&mut reader, &mut io).await, (frame(&ACK), addr));
        assert_eq!(next_frame(&mut reader, &mut io).await, (full_frame, addr));
        assert_eq!(next_frame(&mut reader, &mut io).await, (frame(&ACK), addr));
    }

    #[tokio::test]
    async fn udp_stream_full_size_datagram_after_the_longest_incomplete_frame_is_not_truncated() {
        let (mut io, local) = bound().await;
        let (sender, addr) = sender().await;
        let (truncated, _) = full_frame(0xAA);
        let (full, full_frame) = full_frame(0xBB);
        // all but the last byte of a frame, whose end never arrives
        sender
            .send_to(&truncated[..truncated.len() - 1], local)
            .await
            .unwrap();
        sender.send_to(&full, local).await.unwrap();

        let mut reader = udp_stream_reader();
        assert_eq!(next_frame(&mut reader, &mut io).await, (full_frame, addr));
    }

    #[tokio::test]
    async fn udp_stream_full_size_datagrams_that_each_end_in_an_incomplete_frame_are_not_truncated()
    {
        let (mut io, local) = bound().await;
        let (sender, addr) = sender().await;
        let (first, first_frame) = full_frame(0xAA);
        let (second, second_frame) = full_frame(0xBB);
        let (first_start, first_end) = first.split_at_checked(283).unwrap();
        let (second_start, second_end) = second.split_at_checked(283).unwrap();
        let datagrams = [
            [ACK.bytes, first_start].concat(),
            [first_end, second_start].concat(),
            [second_end, ACK.bytes].concat(),
        ];
        assert_eq!(datagrams[1].len(), link::constant::MAX_LINK_FRAME_LENGTH);
        for datagram in datagrams {
            sender.send_to(&datagram, local).await.unwrap();
        }

        let mut reader = udp_stream_reader();
        assert_eq!(next_frame(&mut reader, &mut io).await, (frame(&ACK), addr));
        assert_eq!(next_frame(&mut reader, &mut io).await, (first_frame, addr));
        assert_eq!(next_frame(&mut reader, &mut io).await, (second_frame, addr));
        assert_eq!(next_frame(&mut reader, &mut io).await, (frame(&ACK), addr));
    }

    #[test]
    fn datagram_space_after_the_longest_incomplete_frame_fits_the_largest_datagram_and_one_byte() {
        let (truncated, _) = full_frame(0xAA);
        let mut reader = udp_stream_reader();
        let mut payload = FramePayload::new();
        load(&mut reader, &truncated[..truncated.len() - 1]).unwrap();
        assert_eq!(reader.step(&mut payload), Ok(Step::NeedData));
        // the extra byte shows a datagram that filled the space wasn't truncated
        assert_eq!(
            reader.read_space(true).unwrap().len(),
            link::constant::MAX_LINK_FRAME_LENGTH + 1
        );
    }

    #[test]
    fn datagram_socket_reads_into_all_but_a_short_unread_tail_and_a_stream_after_the_tail() {
        let _bound = WallClockBound::new();
        let mut reader = udp_stream_reader();
        let mut payload = FramePayload::new();
        let size = reader.buffer.buffer.len();
        load(&mut reader, &[ACK.bytes, &ACK.bytes[..1]].concat()).unwrap();
        assert_eq!(reader.step(&mut payload), Ok(Step::Frame(ACK.header)));
        assert_eq!(reader.step(&mut payload), Ok(Step::NeedData));

        assert_eq!(
            reader.read_space(false).unwrap().len(),
            size - ACK.bytes.len() - 1
        );
        assert_eq!(reader.read_space(true).unwrap().len(), size - 1);
    }

    fn udp_addr(port: u16) -> PhysAddr {
        PhysAddr::from(SocketAddr::from(([127, 0, 0, 1], port)))
    }

    /// A datagram reader that read two frames from port 1 and took the first, then lent the
    /// space for the next read, and the space's length
    fn holding_a_frame_from_port_1() -> (Reader, usize) {
        let mut reader = datagram_reader();
        let mut payload = FramePayload::new();
        let datagram = [RESET_LINK.bytes, ACK.bytes].concat();
        let space = reader.read_space(true).unwrap();
        for (dest, src) in space.iter_mut().zip(&datagram) {
            *dest = *src;
        }
        reader.received(datagram.len(), udp_addr(1)).unwrap();
        assert_eq!(
            reader.step(&mut payload),
            Ok(Step::Frame(RESET_LINK.header))
        );
        let space = reader.read_space(true).unwrap().len();
        (reader, space)
    }

    /// the reader's next frame came from port 1, and then it holds nothing
    fn next_frame_is_from_port_1(reader: &mut Reader) {
        let mut payload = FramePayload::new();
        assert_eq!(reader.step(&mut payload), Ok(Step::Frame(ACK.header)));
        assert_eq!(reader.source(), udp_addr(1));
        assert_eq!(reader.step(&mut payload), Ok(Step::NeedData));
    }

    #[test]
    fn reading_nothing_changes_neither_the_unread_bytes_nor_their_source() {
        let _bound = WallClockBound::new();
        let (mut reader, _) = holding_a_frame_from_port_1();
        let unread = (reader.buffer.begin, reader.buffer.end);

        assert_eq!(reader.received(0, udp_addr(2)), Ok(()));
        assert_eq!((reader.buffer.begin, reader.buffer.end), unread);
        next_frame_is_from_port_1(&mut reader);
    }

    #[test]
    fn count_larger_than_the_space_changes_neither_the_unread_bytes_nor_their_source() {
        let _bound = WallClockBound::new();
        let (mut reader, space) = holding_a_frame_from_port_1();
        let unread = (reader.buffer.begin, reader.buffer.end);

        assert_eq!(
            reader.received(space + 1, udp_addr(2)),
            Err(LogicError::Size)
        );
        assert_eq!(
            reader.received(usize::MAX, udp_addr(2)),
            Err(LogicError::Size)
        );
        assert_eq!((reader.buffer.begin, reader.buffer.end), unread);
        next_frame_is_from_port_1(&mut reader);
    }

    /// The frames a stream reader for `fragment_size` reads from `input` when every read fills
    /// its buffer, and whether a read found the buffer full with part of a frame unread
    fn receive_filling_the_buffer(
        modes: LinkConfig,
        fragment_size: usize,
        input: &[u8],
    ) -> (Vec<Frame>, bool) {
        let mut reader = Reader::new(modes, fragment_size);
        let mut payload = FramePayload::new();
        let mut frames = Vec::new();
        let mut full_with_partial_frame = false;
        let mut rest = input;
        while !rest.is_empty() {
            if reader.buffer.is_full() && reader.buffer.num_bytes_unread() > 0 {
                full_with_partial_frame = true;
            }
            let space = reader.read_space(false).unwrap().len();
            assert_ne!(space, 0);
            let (chunk, tail) = rest.split_at_checked(space.min(rest.len())).unwrap();
            feed(&mut reader, &mut payload, chunk, &mut frames).unwrap();
            rest = tail;
        }
        (frames, full_with_partial_frame)
    }

    #[test]
    fn stream_reader_keeps_a_partial_frame_when_its_buffer_fills() {
        let (first, first_frame) = full_frame(0xAA);
        let (second, second_frame) = full_frame(0xBB);
        let (third, third_frame) = full_frame(0xCC);
        let input = [
            ACK.bytes,
            &first,
            UNCONFIRMED_USER_DATA.bytes,
            &second,
            MULTI_BLOCK_USER_DATA.bytes,
            &third,
            CONFIRM_USER_DATA.bytes,
            ACK.bytes,
        ]
        .concat();
        let expected = vec![
            frame(&ACK),
            first_frame,
            frame(&UNCONFIRMED_USER_DATA),
            second_frame,
            frame(&MULTI_BLOCK_USER_DATA),
            third_frame,
            frame(&CONFIRM_USER_DATA),
            frame(&ACK),
        ];

        for mode in [LinkErrorMode::Discard, LinkErrorMode::Close] {
            // the smallest buffer: one frame's read after the longest incomplete frame
            assert_eq!(
                receive_filling_the_buffer(
                    LinkConfig::stream(mode),
                    link::constant::MAX_APP_BYTES_PER_FRAME,
                    &input,
                ),
                (expected.clone(), true),
                "{mode:?}"
            );
        }
    }

    /// Property: however a stream arrives, a stream reader reads the same frames from it, and
    /// stops with the same error, as a parser given all of it at once. Without changes, those are
    /// the frames written to it. With one changed byte, Close mode fails with the error for that
    /// byte after the frames before it, and Discard mode reads the frames before it first.
    ///
    /// The frames are written with the production formatter, so the clean case checks encoding
    /// and parsing as a round trip against the generator's own fields; the frames in `test_data`
    /// pin the bytes. The error each changed byte must cause comes from the kind of change
    /// (the CRCs detect any one-byte change), independently of the parser. What Discard mode reads
    /// after the change is compared only with a one-shot parse by the same `Parser`, which still
    /// catches a reader that skips differently once a frame is split across reads.
    ///
    /// The generator writes 1 to 11 frames with any control byte and addresses, with or without
    /// data of up to the most a frame carries (weighted toward the most), then a valid sentinel
    /// frame, so that what follows a change is observable. Three cases in four change one byte of
    /// one frame: a start byte, the length (to less than 5), a byte of the header or its CRC, or a
    /// byte of the body. The reader is sized for fragments of one frame's data or of 2048 bytes,
    /// and reads take 1 to 300 bytes in a repeating pattern, so frames split across reads and a
    /// buffer that fills with part of a frame are common. Not generated: bytes inserted or removed
    /// between frames, truncated frames, a length that is valid but wrong, and datagram mode; the
    /// `corruptions()` table, the truncated-frame examples and the datagram and UDP examples above
    /// cover those.
    mod chunking {
        use scursor::WriteCursor;

        use super::*;
        use crate::link::format::{format_data_frame, format_header_only, Payload};
        use crate::link::header::{AnyAddress, ControlField};

        use proptest::prelude::*;

        /// a frame's control byte, destination, source and payload, as raw values
        type RawFrame = (u8, u16, u16, Vec<u8>);

        fn raw((header, payload): Frame) -> RawFrame {
            (
                header.control.to_u8(),
                header.destination.value(),
                header.source.value(),
                payload,
            )
        }

        #[derive(Clone, Debug)]
        struct GeneratedFrame {
            control: u8,
            destination: u16,
            source: u16,
            /// the transport header and application data, if the frame carries data
            data: Option<(u8, Vec<u8>)>,
        }

        impl GeneratedFrame {
            fn encode(&self) -> Vec<u8> {
                let header = Header::new(
                    ControlField::from(self.control),
                    AnyAddress::from(self.destination),
                    AnyAddress::from(self.source),
                );
                let mut buffer = [0; link::constant::MAX_LINK_FRAME_LENGTH];
                let mut cursor = WriteCursor::new(&mut buffer);
                let frame = match &self.data {
                    None => format_header_only(header, &mut cursor),
                    Some((transport, data)) => {
                        format_data_frame(header, Payload::new(*transport, data), &mut cursor)
                    }
                };
                frame.unwrap().frame.to_vec()
            }

            fn raw(&self) -> RawFrame {
                let payload = match &self.data {
                    None => Vec::new(),
                    Some((transport, data)) => [&[*transport], data.as_slice()].concat(),
                };
                (self.control, self.destination, self.source, payload)
            }
        }

        fn generated_frame() -> impl Strategy<Value = GeneratedFrame> {
            let data_length = prop_oneof![
                3 => 0..=link::constant::MAX_APP_BYTES_PER_FRAME,
                1 => Just(link::constant::MAX_APP_BYTES_PER_FRAME),
            ];
            let data = prop::option::of((
                any::<u8>(),
                data_length.prop_flat_map(|n| prop::collection::vec(any::<u8>(), n)),
            ));
            (any::<u8>(), any::<u16>(), any::<u16>(), data).prop_map(
                |(control, destination, source, data)| GeneratedFrame {
                    control,
                    destination,
                    source,
                    data,
                },
            )
        }

        /// a valid frame after the generated ones, so that what follows a corruption is observable
        fn sentinel() -> GeneratedFrame {
            GeneratedFrame {
                control: 0x00,
                destination: 1024,
                source: 1,
                data: None,
            }
        }

        /// One changed byte of one frame, by the error it causes
        #[derive(Clone, Debug)]
        enum Corruption {
            /// XOR the first start byte, or the second
            Start { second: bool, xor: u8 },
            /// a length below the minimum of 5
            Length(u8),
            /// XOR a byte of the control, address or CRC fields
            Header { byte: prop::sample::Index, xor: u8 },
            /// XOR a byte after the header, in a frame that carries data
            Body { byte: prop::sample::Index, xor: u8 },
        }

        fn corruption() -> impl Strategy<Value = (prop::sample::Index, Corruption)> {
            let xor = || 1..=u8::MAX;
            let corruption = prop_oneof![
                (any::<bool>(), xor()).prop_map(|(second, xor)| Corruption::Start { second, xor }),
                (0..5u8).prop_map(Corruption::Length),
                (any::<prop::sample::Index>(), xor())
                    .prop_map(|(byte, xor)| Corruption::Header { byte, xor }),
                (any::<prop::sample::Index>(), xor())
                    .prop_map(|(byte, xor)| Corruption::Body { byte, xor }),
            ];
            (any::<prop::sample::Index>(), corruption)
        }

        /// Change one byte of a frame, chosen among the frames with data for a body corruption,
        /// and return the frame's position and the error the change causes: the CRCs detect any
        /// change of one byte in the header or a block
        fn corrupt(
            encoded: &mut [Vec<u8>],
            frame: prop::sample::Index,
            corruption: &Corruption,
        ) -> Option<(usize, FrameError)> {
            let with_data: Vec<usize> = (0..encoded.len())
                .filter(|position| encoded[*position].len() > link::constant::LINK_HEADER_LENGTH)
                .collect();
            let position = match corruption {
                Corruption::Body { .. } if with_data.is_empty() => return None,
                Corruption::Body { .. } => with_data[frame.index(with_data.len())],
                _ => frame.index(encoded.len()),
            };
            let bytes = &mut encoded[position];
            let error = match *corruption {
                Corruption::Start { second, xor } => {
                    let offset = usize::from(second);
                    bytes[offset] ^= xor;
                    if second {
                        FrameError::UnexpectedStart2(bytes[offset])
                    } else {
                        FrameError::UnexpectedStart1(bytes[offset])
                    }
                }
                Corruption::Length(length) => {
                    bytes[2] = length;
                    FrameError::BadLength(length)
                }
                Corruption::Header { byte, xor } => {
                    bytes[3..link::constant::LINK_HEADER_LENGTH][byte.index(7)] ^= xor;
                    FrameError::BadHeaderCrc
                }
                Corruption::Body { byte, xor } => {
                    let body = &mut bytes[link::constant::LINK_HEADER_LENGTH..];
                    body[byte.index(body.len())] ^= xor;
                    FrameError::BadBodyCrc
                }
            };
            Some((position, error))
        }

        /// The frames a parser reads from all of `input` at once, and the error that stopped it,
        /// if any
        fn scan(mode: LinkErrorMode, input: &[u8]) -> (Vec<RawFrame>, Option<LinkFault>) {
            let mut parser = Parser::new(mode);
            let mut cursor = ReadCursor::new(input);
            let mut payload = FramePayload::new();
            let mut frames = Vec::new();
            loop {
                match parser.parse(&mut cursor, &mut payload) {
                    Ok(Some(header)) => frames.push(raw((header, payload.get().to_vec()))),
                    Ok(None) => return (frames, None),
                    Err(err) => return (frames, Some(err.into())),
                }
            }
        }

        /// The frames a stream reader reads from `input` when each read returns at most the next
        /// of `reads` bytes, cycling through them, and the error that stopped it, if any
        fn receive_in_reads(
            modes: LinkConfig,
            fragment_size: usize,
            input: &[u8],
            reads: &[usize],
        ) -> (Vec<RawFrame>, Option<LinkFault>) {
            let mut reader = Reader::new(modes, fragment_size);
            let mut payload = FramePayload::new();
            let mut frames = Vec::new();
            let mut rest = input;
            let mut error = None;
            for read in reads.iter().cycle() {
                if rest.is_empty() {
                    break;
                }
                let space = reader.read_space(false).unwrap().len();
                assert_ne!(space, 0);
                let (chunk, tail) = rest
                    .split_at_checked(space.min(*read).min(rest.len()))
                    .unwrap();
                if let Err(err) = feed(&mut reader, &mut payload, chunk, &mut frames) {
                    error = Some(err);
                    break;
                }
                rest = tail;
            }
            (frames.into_iter().map(raw).collect(), error)
        }

        /// A frame whose data holds a whole frame in its first block: with its own start byte
        /// changed, Discard mode finds the inner frame while it looks for the next one
        #[test]
        fn discard_mode_reads_a_frame_inside_the_data_of_a_corrupt_frame() {
            let outer = GeneratedFrame {
                control: 0xC4,
                destination: 1,
                source: 1024,
                data: Some((0xC0, [ACK.bytes, &[0; 5]].concat())),
            };
            let mut corrupt = outer.encode();
            corrupt[0] ^= 0xFF;
            let input = [&corrupt, RESET_LINK.bytes].concat();
            for chunks in chunkings(&input) {
                assert_eq!(
                    receive(LinkConfig::stream(LinkErrorMode::Discard), &chunks),
                    (vec![frame(&ACK), frame(&RESET_LINK)], None),
                    "read as {chunks:02X?}"
                );
            }
        }

        proptest! {
            #![proptest_config(crate::util::test_support::proptest_config(256))]

            /// However a stream arrives, a stream reader reads the same frames from it as a parser
            /// given all of it at once. Without changes, those are the frames written to it. With
            /// one changed byte, Close mode closes the reader with the error for that byte after
            /// the frames before it, and Discard mode reads the frames before it first.
            #[test]
            fn stream_reader_reads_the_written_frames_however_they_arrive(
                frames in prop::collection::vec(generated_frame(), 1..12),
                corruption in prop::option::weighted(0.75, corruption()),
                fragment_size in prop::sample::select(vec![
                    link::constant::MAX_APP_BYTES_PER_FRAME,
                    2048,
                ]),
                reads in prop::collection::vec(1..=300usize, 1..16),
            ) {
                let mut encoded: Vec<Vec<u8>> = frames.iter().map(GeneratedFrame::encode).collect();
                let corrupted = corruption
                    .and_then(|(frame, corruption)| corrupt(&mut encoded, frame, &corruption));
                let input = [encoded.concat(), sentinel().encode()].concat();
                let clean: Vec<RawFrame> = frames.iter().map(GeneratedFrame::raw).collect();

                for mode in [LinkErrorMode::Discard, LinkErrorMode::Close] {
                    let received =
                        receive_in_reads(LinkConfig::stream(mode), fragment_size, &input, &reads);
                    prop_assert_eq!(&received, &scan(mode, &input), "{:?}", mode);
                    match (corrupted, mode) {
                        (None, _) => {
                            let expected = [clean.clone(), vec![sentinel().raw()]].concat();
                            prop_assert_eq!(received, (expected, None), "{:?}", mode);
                        }
                        (Some((position, err)), LinkErrorMode::Close) => {
                            let expected = clean[..position].to_vec();
                            let fault = LinkFault::from(ParseError::BadFrame(err));
                            prop_assert_eq!(received, (expected, Some(fault)));
                        }
                        (Some((position, _)), LinkErrorMode::Discard) => {
                            prop_assert!(received.0.starts_with(&clean[..position]));
                            prop_assert_eq!(received.1, None);
                        }
                    }
                }
            }
        }
    }
}
