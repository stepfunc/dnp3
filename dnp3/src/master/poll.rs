// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::Period;
use crate::app::Shutdown;
use crate::link::EndpointAddress;
use crate::master::MasterApplication;
use crate::master::PollError;
use crate::master::ReadRequest;
use dnp3_core::master::PollId;

use crate::master::promise::Promise;

use crate::master::MasterChannel;

pub(crate) enum PollMsg {
    /// replies with the id of the new poll
    Add(
        EndpointAddress,
        ReadRequest,
        Period,
        Promise<Result<PollId, PollError>>,
    ),
    Remove(PollId),
    Demand(PollId),
}

/// Handle to a poll bound to a master association
///
/// Dropping it leaves the poll running. Like every handle made from the master's channel, it
/// keeps the master running while it exists.
#[must_use = "dropping the handle leaves the poll running, but the master shuts down once its channel and every handle to it are dropped"]
pub struct PollHandle<A: MasterApplication> {
    channel: MasterChannel<A>,
    pub(crate) id: PollId,
}

// written out, since a derive would require `A: Clone`
impl<A: MasterApplication> Clone for PollHandle<A> {
    fn clone(&self) -> Self {
        Self {
            channel: self.channel.clone(),
            id: self.id,
        }
    }
}

impl<A: MasterApplication> std::fmt::Debug for PollHandle<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PollHandle")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl<A: MasterApplication> PollHandle<A> {
    pub(crate) fn new(channel: MasterChannel<A>, id: PollId) -> Self {
        Self { channel, id }
    }

    /// Flag the poll for immediate execution prior to its period elapsing
    ///
    /// If the poll is running, it runs again as soon as that run completes.
    pub async fn demand(&self) -> Result<(), Shutdown> {
        self.channel
            .send_poll_message(PollMsg::Demand(self.id))
            .await
    }

    /// Remove the poll from the association
    pub async fn remove(self) -> Result<(), Shutdown> {
        self.channel
            .send_poll_message(PollMsg::Remove(self.id))
            .await
    }
}
