// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::vec;
use alloc::vec::Vec;

use crate::link::EndpointAddress;
use crate::outstation::database::DatabaseAccess;
use crate::outstation::{OutstationApplication, OutstationConfig};

/// The outstations of a channel, collected before its [`Outstation`](crate::outstation::Outstation)
/// exists, in the order they were added
///
/// The order matters: the first outstation added sends the channel's keep-alive, the first that
/// enables the self address answers it, and broadcasts and timers go to the outstations in this
/// order.
pub struct OutstationSetup<A: OutstationApplication, D: DatabaseAccess>(Vec<StationSetup<A, D>>);

/// An outstation added to an [`OutstationSetup`]
pub(crate) struct StationSetup<A: OutstationApplication, D: DatabaseAccess> {
    pub(crate) config: OutstationConfig,
    pub(crate) database: D,
    pub(crate) application: A,
}

impl<A: OutstationApplication, D: DatabaseAccess> OutstationSetup<A, D> {
    /// No outstations yet
    pub fn new() -> Self {
        Self(Vec::new())
    }

    /// Just the outstation `config` describes, with its `database` and `application`: the setup
    /// of a channel of one outstation
    ///
    /// [`Self::add_outstation`] can still add more, after this one.
    pub fn single(config: OutstationConfig, database: D, application: A) -> Self {
        Self(vec![StationSetup {
            config,
            database,
            application,
        }])
    }

    /// Add the outstation `config` describes, with its `database` and `application`
    ///
    /// Fails if the setup already has an outstation with the same link address.
    pub fn add_outstation(
        &mut self,
        config: OutstationConfig,
        database: D,
        application: A,
    ) -> Result<(), OutstationError> {
        let address = config.outstation_address;
        if self
            .0
            .iter()
            .any(|x| x.config.outstation_address == address)
        {
            return Err(OutstationError(OutstationErrorDetail::DuplicateAddress(
                address,
            )));
        }
        self.0.push(StationSetup {
            config,
            database,
            application,
        });
        Ok(())
    }

    /// The outstations, in the order they were added
    pub(crate) fn into_stations(self) -> Vec<StationSetup<A, D>> {
        self.0
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> Default for OutstationSetup<A, D> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> core::fmt::Debug for OutstationSetup<A, D> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("OutstationSetup").finish_non_exhaustive()
    }
}

/// The error of adding an outstation to a channel
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct OutstationError(OutstationErrorDetail);

/// What kind of [`OutstationError`] occurred
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OutstationErrorKind {
    /// The channel already has an outstation with the address
    DuplicateAddress,
}

impl OutstationError {
    /// What kind of error this is
    pub fn kind(&self) -> OutstationErrorKind {
        match self.0 {
            OutstationErrorDetail::DuplicateAddress(_) => OutstationErrorKind::DuplicateAddress,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
enum OutstationErrorDetail {
    #[error("the channel already has an outstation with address: {0}")]
    DuplicateAddress(EndpointAddress),
}
