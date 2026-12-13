// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::net::SocketAddr;
use std::num::NonZeroUsize;

use tokio::task::{JoinError, JoinSet};

/// The tasks a server runs for new connections before it can hand them over, such as TLS
/// handshakes, at most a configured number at once
///
/// A server keeps accepting while the pool is full, and closes each new connection that needs a
/// task, so connections that need none are still served. Dropping the pool aborts its tasks.
pub(crate) struct TaskPool<T> {
    tasks: JoinSet<T>,
    limit: Limit,
}

/// How many tasks a pool runs, and the log of the connections it refuses, which doesn't depend
/// on what the tasks return
struct Limit {
    max: NonZeroUsize,
    /// the name of the setting that raises the limit, for the log
    setting: &'static str,
    /// whether the pool refused a connection since a task last finished, so that a burst of
    /// refusals logs one warning
    refusing: bool,
}

impl<T: Send + 'static> TaskPool<T> {
    /// An empty pool of at most `max` tasks, which `setting` configures
    pub(crate) fn new(max: NonZeroUsize, setting: &'static str) -> Self {
        Self {
            tasks: JoinSet::new(),
            limit: Limit {
                max,
                setting,
                refusing: false,
            },
        }
    }

    /// Run `task` for the connection from `peer`, or drop it, closing the connection it owns, if
    /// the pool is full
    pub(crate) fn try_spawn<F: Future<Output = T> + Send + 'static>(
        &mut self,
        peer: SocketAddr,
        task: F,
    ) {
        if self.tasks.len() < self.limit.max.get() {
            self.tasks.spawn(task);
        } else {
            self.limit.refuse(peer);
        }
    }

    /// The output of the next task to finish, freeing its place. Never completes while no task
    /// runs. Cancel safe.
    pub(crate) async fn join_next(&mut self) -> Result<T, JoinError> {
        let Some(result) = self.tasks.join_next().await else {
            return std::future::pending().await;
        };
        self.limit.refusing = false;
        result
    }
}

impl Limit {
    /// Log the connection from `peer`, refused: the first refusal since a task finished warns
    fn refuse(&mut self, peer: SocketAddr) {
        let Self {
            max,
            setting,
            refusing,
        } = *self;
        if refusing {
            tracing::debug!("{max} tasks running ({setting}), closing connection from {peer}");
        } else {
            tracing::warn!(
                "{max} tasks running ({setting}), closing connection from {peer}; further \
                 connections refused before a task finishes are logged at debug level"
            );
            self.refusing = true;
        }
    }
}
