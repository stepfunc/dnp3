// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The I/O both drivers run for their cores: the writes of what a core offers, and its reads
//!
//! A write runs to completion, or the connection ends: the drivers race a write only against
//! signals that end the connection, and against the deadline the core offers with it, which ends
//! the connection too. So a write cut short is never followed by another on the same connection,
//! and none has to resume. Only a read is raced against handle messages, deadlines and database
//! wakeups, which loses nothing: the bytes read so far stay buffered in the core.

use std::io::ErrorKind;

use crate::decode::PhysDecodeLevel;
use crate::phys::PhysLayer;
use crate::util::lifecycle::RunError;
use dnp3_core::driver::Now;
use dnp3_core::driver::{Core, Read, Transmit};

/// Read into the space `read` lends, and tell the core what was read
pub(crate) async fn read_into<C: Core>(
    io: &mut PhysLayer,
    level: PhysDecodeLevel,
    mut read: Read<'_, C>,
) -> Result<(), std::io::Error> {
    let (count, source) = io.read(read.space(), level).await?;
    read.received(count, source);
    Ok(())
}

/// What ends a connection whose write is still unfinished at the deadline the core offered with
/// it: an I/O timeout, so requests see a connection failure
pub(crate) fn write_timed_out() -> RunError {
    std::io::Error::from(ErrorKind::TimedOut).into()
}

/// Write the bytes `tx` offers, a link-layer reply or a frame, and the frames that follow it in
/// its transmission, telling the core each time they're written at the time `now` reads
pub(crate) async fn write_frames<C: Core, N: Fn() -> Now>(
    io: &mut PhysLayer,
    level: PhysDecodeLevel,
    now: N,
    mut tx: Transmit<'_, C>,
) -> Result<(), std::io::Error> {
    loop {
        let chunk = tx.chunk();
        io.write_frame(chunk.bytes(), chunk.destination(), level)
            .await?;
        // nothing runs between the write and the next offer, so they share one reading
        match tx.written(now()) {
            Some(next) => tx = next,
            None => return Ok(()),
        }
    }
}
