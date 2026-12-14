// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The I/O both drivers run for their cores, and what they race it against: the writes of what
//! a core offers, and its waits for bytes to read
//!
//! A write runs to completion, or the connection ends. Three things cut one short: a disable or
//! a shutdown, which it is raced against here; the write timeout, which fails it; and, for an
//! outstation on a server, a connection that replaces this one, which its driver races the whole
//! step against. Each ends the connection, which is dropped. So a write cut short is never
//! followed by another on the same connection, and none has to resume. Only a read is raced against handle messages, deadlines and database
//! wakeups, which loses nothing: the bytes read so far stay buffered in the core.

use std::future::Future;

use dnp3_core::driver::{Core, MonotonicTime, Now, Read, Transmit};

use crate::app::Shutdown;
use crate::decode::PhysDecodeLevel;
use crate::phys::{PhysLayer, PhysSettings};
use crate::util::channel::RequestReceiver;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::RunError;
use crate::util::run_state::RunObserver;

/// Write the bytes `tx` offers, a link-layer reply or the first frame of a transmission, and the
/// frames that follow it, unless a disable or a shutdown comes first
///
/// A write can block on a peer that stops reading, until the write timeout fails it. Biased: a
/// stop already requested writes nothing. Handle messages wait meanwhile: the write borrows the
/// core, and with it what they change. One race covers all the frames of a transmission: they
/// only continue what was formatted, and nothing else needs to run between them. The core
/// formatted and logged the first frame before this race, so a stop requested from a callback
/// that ran as it did leaves TX logs of a frame never written. A written frame starts the core's
/// timers, which read no wall time.
pub(crate) async fn transmit<C: Core>(
    run: &mut RunObserver,
    io: &mut PhysLayer,
    settings: PhysSettings,
    clock: TokioClock,
    tx: Transmit<'_, C>,
) -> Result<(), RunError> {
    tokio::select! {
        biased;
        stop = run.stopped() => Err(stop.into()),
        res = write_frames(io, settings, clock, tx) => Ok(res?),
    }
}

/// Wait for the first of a stop, bytes to read, a handle message, the deadline and `wake`, a
/// role's own reason to poll its core again. Returns the message, for the driver to process once
/// the read no longer borrows the core, or nothing. A dropped read loses nothing: what was read
/// stays in the core
///
/// The order is fixed, where Tokio's unbiased `select!` would let a deadline that is due beat a
/// readable socket at random, which no test could pin:
///
/// - the stop first, so nothing that keeps another arm ready can hold off a disable;
/// - the read before the queue, so handle traffic can't starve the peer. One queued message is
///   taken with each read, so a peer that keeps the socket readable can't starve the handles
///   either;
/// - the read before the deadline, so what arrived by its deadline is read: the core processes
///   what was read before it runs its timers;
/// - the deadline and `wake` last. They only wake the driver, and can't starve anything:
///   whichever arm returns, the next poll runs what is due.
pub(crate) async fn wait<C: Core, T, W: Future<Output = ()>>(
    messages: &mut RequestReceiver<T>,
    io: &mut PhysLayer,
    level: PhysDecodeLevel,
    read: Read<'_, C>,
    clock: TokioClock,
    deadline: Option<MonotonicTime>,
    wake: W,
) -> Result<Option<T>, RunError> {
    tokio::select! {
        biased;
        stop = messages.run.stopped() => Err(stop.into()),
        res = read_into(io, level, read) => {
            res?;
            Ok(messages.take_ready().await)
        }
        message = messages.queue.recv() => Ok(Some(message.ok_or(Shutdown::default())?)),
        () = clock.sleep_until(deadline) => Ok(None),
        () = wake => Ok(None),
    }
}

/// Read into the space `read` lends, and tell the core what was read
async fn read_into<C: Core>(
    io: &mut PhysLayer,
    level: PhysDecodeLevel,
    mut read: Read<'_, C>,
) -> Result<(), std::io::Error> {
    let (count, source) = io.read(read.space(), level).await?;
    read.received(count, source);
    Ok(())
}

/// Write the bytes `tx` offers and the frames that follow it in its transmission, telling the
/// core each time they're written at the time `clock` reads. Each write has the write timeout of
/// `settings` to itself
// an `async fn` would add 96 bytes to the future of a master's session
fn write_frames<'a, C: Core>(
    io: &'a mut PhysLayer,
    settings: PhysSettings,
    clock: TokioClock,
    mut tx: Transmit<'a, C>,
) -> impl Future<Output = Result<(), std::io::Error>> + 'a {
    async move {
        loop {
            let chunk = tx.chunk();
            io.write_frame(chunk.bytes(), chunk.destination(), settings)
                .await?;
            // nothing runs between the write and the next offer, so they share one reading
            match tx.written(Now::new(clock.now(), None)) {
                Some(next) => tx = next,
                None => return Ok(()),
            }
        }
    }
}
