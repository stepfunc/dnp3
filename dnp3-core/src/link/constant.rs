// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub(crate) const START1: u8 = 0x05;
pub(crate) const START2: u8 = 0x64;

pub(crate) const MAX_FRAME_PAYLOAD_LENGTH: usize = 250;
pub(crate) const LINK_HEADER_LENGTH: usize = 10;
pub(crate) const MAX_LINK_FRAME_LENGTH: usize = 292;
pub(crate) const MAX_APP_BYTES_PER_FRAME: usize = MAX_FRAME_PAYLOAD_LENGTH - 1;
pub(crate) const MIN_HEADER_LENGTH_VALUE: u8 = 5;
pub(crate) const MAX_BLOCK_SIZE: usize = 16;
pub(crate) const CRC_LENGTH: usize = 2;
pub(crate) const MAX_BLOCK_SIZE_WITH_CRC: usize = MAX_BLOCK_SIZE + CRC_LENGTH;
