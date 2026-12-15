// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;

use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::master::messages::Message;
use crate::master::session::task::MasterRunner;
use crate::master::MasterApplication;
use crate::outstation::session::task::OutstationRunner;
use crate::outstation::OutstationApplication;
use crate::phys::PhysLayer;
use crate::util::channel::RequestReceiver;
use crate::util::lifecycle::RunError;

/// What a connection supplies for the session it opens, apart from the physical layer
#[derive(Default, Copy, Clone, Debug)]
pub(crate) struct SessionSettings {
    /// The outstation's master address for this session instead of the configured one
    pub(crate) master_address: Option<EndpointAddress>,
}

/// What the shared connection code needs from a master or outstation session
pub(crate) trait RoleSession {
    /// What the role's handles send its task
    type Message;

    /// The channel's run state and the handles' messages, for the waits between sessions: a wait
    /// races a stop, or the channel being enabled, with whatever else it waits on, and takes the
    /// messages meanwhile
    fn messages(&mut self) -> &mut RequestReceiver<Self::Message>;

    /// Process a handle message received while there is no session: a request is refused, and
    /// anything else applies
    fn process_offline(&mut self, message: Self::Message);

    /// Run a session on the physical layer `io` that a connection opened with `settings`
    fn run(
        &mut self,
        io: &mut PhysLayer,
        settings: SessionSettings,
    ) -> impl Future<Output = RunError>;

    /// End the session for good once it has stopped: requests still queued fail with `Shutdown`
    fn finish(self) -> impl Future<Output = ()>;
}

impl<A: MasterApplication> RoleSession for MasterRunner<A> {
    type Message = Message<A>;

    fn messages(&mut self) -> &mut RequestReceiver<Message<A>> {
        self.messages()
    }

    fn process_offline(&mut self, message: Message<A>) {
        self.process_offline(message);
    }

    fn run(
        &mut self,
        io: &mut PhysLayer,
        settings: SessionSettings,
    ) -> impl Future<Output = RunError> {
        if settings.master_address.is_some() {
            tracing::warn!("Attempted to change master address on a master session. This feature is only supported for outstation clients.");
        }
        self.run(io, None)
    }

    fn finish(self) -> impl Future<Output = ()> {
        self.finish()
    }
}

impl<A: OutstationApplication> RoleSession for OutstationRunner<A> {
    type Message = DecodeLevel;

    fn messages(&mut self) -> &mut RequestReceiver<DecodeLevel> {
        self.messages()
    }

    fn process_offline(&mut self, level: DecodeLevel) {
        self.process_offline(level);
    }

    fn run(
        &mut self,
        io: &mut PhysLayer,
        settings: SessionSettings,
    ) -> impl Future<Output = RunError> {
        self.run(io, settings.master_address)
    }

    fn finish(self) -> impl Future<Output = ()> {
        self.finish()
    }
}
