// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The waits of a channel that has no session: while it's disabled, and before it tries again
//!
//! Both take the handles' messages offline meanwhile, so a call that waits for the task, such as
//! adding an association, returns while the channel is disabled or between connections, and a
//! request is refused instead of being held.

use std::time::Duration;

use crate::app::Shutdown;
use crate::session::RoleSession;
use crate::util::deadline::deadline;
use crate::util::lifecycle::StopReason;

/// Wait until the channel of `session` is enabled, which allows it to run, or fail if it's shut
/// down meanwhile
pub(crate) async fn wait_for_enabled<S: RoleSession>(session: &mut S) -> Result<(), Shutdown> {
    loop {
        let messages = session.messages();
        // biased, so an enable isn't held up by the messages queued behind it
        let message = tokio::select! {
            biased;
            res = messages.run.enabled() => return res,
            message = messages.queue.recv() => message.ok_or(Shutdown::default())?,
        };
        session.process_offline(message);
    }
}

/// Wait `duration` before `session` tries again, unless it's disabled or shut down meanwhile
pub(crate) async fn wait_for_retry<S: RoleSession>(
    session: &mut S,
    duration: Duration,
) -> Result<(), StopReason> {
    let deadline = deadline(tokio::time::Instant::now(), duration);

    loop {
        let messages = session.messages();
        // biased: the deadline fires once, so ahead of the queue it can't starve it, while
        // handle calls that keep the queue ready would hold off a deadline behind it
        let message = tokio::select! {
            biased;
            stop = messages.run.stopped() => return Err(stop),
            () = tokio::time::sleep_until(deadline) => return Ok(()),
            message = messages.queue.recv() => message.ok_or(Shutdown::default())?,
        };
        session.process_offline(message);
    }
}
