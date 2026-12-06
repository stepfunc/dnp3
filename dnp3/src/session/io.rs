// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The I/O both drivers run for their cores: the read arm, and the writes of a transmission's
//! bytes

use crate::decode::PhysDecodeLevel;
use crate::phys::{PhysLayer, WriteProgress};
use crate::transport::real::token::{Input, ReadStep, Role, Transmit, Wait};
use crate::util::clock::Now;
use crate::util::lifecycle::RunError;

/// Write the link-layer replies and read the bytes the read arm `read` asks for, until it yields
/// input for the core
///
/// Dropping it at any point loses nothing: a reply keeps its place in the core and `progress`
/// how much of it the stream took, ready input stays in the core, and the bytes read so far stay
/// buffered there.
pub(crate) async fn read_arm<'a, C: Role>(
    io: &mut PhysLayer,
    progress: &mut WriteProgress,
    level: PhysDecodeLevel,
    mut read: Wait<'a, C>,
) -> Result<Input<'a, C>, RunError> {
    loop {
        read = match read.step() {
            ReadStep::Reply { mut reply, .. } => {
                let chunk = reply.chunk();
                io.write_frame(chunk.bytes(), chunk.destination(), progress, level)
                    .await?;
                reply.written()
            }
            ReadStep::Read {
                read: mut space, ..
            } => {
                let (count, source) = io.read(space.space(), level).await?;
                space.received(count, source)
            }
            ReadStep::Input { input, .. } => return Ok(input),
            ReadStep::Close { fault, .. } => return Err(fault.into()),
        };
    }
}

/// Write the bytes `tx` offers and those the core offers after them, telling the core each time
/// they're written at the time `now` reads, until the last bytes of the transmission are
///
/// `progress` records how much of the bytes being written the stream took, so a dropped call
/// followed by another resumes them where it stopped.
pub(crate) async fn write_frames<C: Role, N: Fn() -> Now>(
    io: &mut PhysLayer,
    progress: &mut WriteProgress,
    level: PhysDecodeLevel,
    now: N,
    mut tx: Transmit<'_, C>,
) -> Result<(), std::io::Error> {
    loop {
        let chunk = tx.bytes();
        io.write_frame(chunk.bytes(), chunk.destination(), progress, level)
            .await?;
        // nothing runs between the write and the next offer, so they share one reading
        match tx.next(now()) {
            Some(next) => tx = next,
            None => return Ok(()),
        }
    }
}
