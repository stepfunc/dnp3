// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The I/O both drivers run for their cores: the writes of a transmission's bytes and of a
//! link-layer reply, and the reads of the receive side
//!
//! A write runs to completion, or the connection ends: the drivers race a write only against
//! signals that end the connection (and a reply also against its wait's deadline, which ends the
//! connection too), so a write cut short is never followed by another on the same connection,
//! and none has to resume. Only a read is raced against handle messages, deadlines and database
//! wakeups, which loses nothing: the bytes read so far stay buffered in the core.

use std::io::ErrorKind;

use crate::decode::PhysDecodeLevel;
use crate::phys::PhysLayer;
use crate::util::lifecycle::RunError;
use dnp3_core::driver::Now;
use dnp3_core::driver::{Read, Receive, Reply, Role, Transmit};

/// Write the link-layer reply `reply` holds, returning the receive token it continues
pub(crate) async fn write_reply<'a, C: Role>(
    io: &mut PhysLayer,
    level: PhysDecodeLevel,
    reply: Reply<'a, C>,
) -> Result<Receive<'a, C>, std::io::Error> {
    let chunk = reply.chunk();
    io.write_frame(chunk.bytes(), chunk.destination(), level)
        .await?;
    Ok(reply.written())
}

/// Read into the space `read` lends, returning the receive token it continues
pub(crate) async fn read_into<'a, C: Role>(
    io: &mut PhysLayer,
    level: PhysDecodeLevel,
    mut read: Read<'a, C>,
) -> Result<Receive<'a, C>, std::io::Error> {
    let (count, source) = io.read(read.space(), level).await?;
    Ok(read.received(count, source))
}

/// What ends a connection whose link-layer reply is still being written when its wait's deadline
/// passes: an I/O timeout, so requests see a connection failure
pub(crate) fn reply_timed_out() -> RunError {
    std::io::Error::from(ErrorKind::TimedOut).into()
}

/// Write the bytes `tx` offers and those the core offers after them, telling the core each time
/// they're written at the time `now` reads, until the last bytes of the transmission are
pub(crate) async fn write_frames<C: Role, N: Fn() -> Now>(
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
