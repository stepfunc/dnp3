// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::outstation::database::Database;
use crate::outstation::{
    OutstationApplication, OutstationBuilder, OutstationChannelConfig, OutstationConfig,
    OutstationError, OutstationHandle,
};
use crate::tcp::{AddressFilter, FilterError, Server};

/// The handle to an outstation's database that the bindings' application adapter lends to
/// foreign callbacks, which can't take the generic database access Rust callbacks are given
#[derive(Clone)]
pub struct DatabaseHandle(crate::outstation::database::DatabaseHandle);

impl std::fmt::Debug for DatabaseHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseHandle").finish_non_exhaustive()
    }
}

impl DatabaseHandle {
    /// Lock the database and apply `func` to it as a transaction, then tell the channel's task
    pub fn transaction<F, R>(&self, func: F) -> R
    where
        F: FnOnce(&mut Database) -> R,
    {
        self.0.transaction(func)
    }
}

/// Fails as [`Server::add_channel`] would with `filter`, so the bindings can refuse a channel before
/// it owns their callbacks: dropping those runs foreign code, which mustn't run under their lock
pub fn check_filter(server: &mut Server, filter: &AddressFilter) -> Result<(), FilterError> {
    server.check_filter(filter)
}

/// [`OutstationBuilder::add_outstation`], with the application that `application` builds from the
/// handle to the outstation's database
pub fn add_outstation<A: OutstationApplication, F: FnOnce(DatabaseHandle) -> A>(
    builder: &mut OutstationBuilder<A>,
    config: OutstationConfig,
    database: Database,
    application: F,
) -> Result<OutstationHandle, OutstationError> {
    builder.add_outstation_with(config, database, |handle| {
        application(DatabaseHandle(handle.clone()))
    })
}

/// Replace the settings of the channel `builder` builds with what `change` makes of them, so the
/// bindings' builder can take channel settings after its outstations
pub fn update_channel_config<A, F>(builder: &mut OutstationBuilder<A>, change: F)
where
    A: OutstationApplication,
    F: FnOnce(OutstationChannelConfig) -> OutstationChannelConfig,
{
    let config = builder.config_mut();
    *config = change(*config);
}
