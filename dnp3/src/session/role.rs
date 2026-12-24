// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;

use crate::app::Shutdown;
use crate::link::EndpointAddress;
use crate::phys::PhysLayer;
use crate::util::lifecycle::RunError;
use crate::util::run_state::RunObserver;

/// What the shared connection code needs from a master or outstation session
pub(crate) trait RoleSession {
    /// The channel's run state
    fn run_state(&mut self) -> &mut RunObserver;

    /// The channel's run state, and the work of a role that has no session, for the waits between
    /// sessions, which race the two: processing the messages of the role's handles. A request is
    /// refused, and anything else applies. It completes only if the handles are gone, which shuts
    /// the channel down, and dropping it loses no message
    fn offline(&mut self) -> (&mut RunObserver, impl Future<Output = Shutdown>);

    /// A connection's handler supplied `address` for the master. An outstation runs its sessions
    /// from now on with that master instead of the one configured, and a master ignores it
    fn set_master_address(&mut self, address: EndpointAddress);

    /// Run a session on the physical layer `io` that a connection opened, and close it when the
    /// session stops, before anything the session left unfinished fails
    fn run(&mut self, io: PhysLayer) -> impl Future<Output = RunError>;

    /// End the session for good once it has stopped: requests still queued fail with `Shutdown`
    fn finish(self) -> impl Future<Output = ()>;
}
