// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::Shutdown;
use crate::link::EndpointAddress;
use crate::master::Channel;
use crate::master::{
    AssociationHandle, MasterApplication, MasterChannel, MasterChannelConfig, MasterConfig,
    PollHandle, UdpMasterChannel,
};
use dnp3_core::master::PollId;

/// `config` with its master settings replaced by what `change` makes of them, so the bindings' one
/// config class can set both
pub fn update_master_config<F>(config: MasterChannelConfig, change: F) -> MasterChannelConfig
where
    F: FnOnce(MasterConfig) -> MasterConfig,
{
    MasterChannelConfig {
        master: change(config.master),
        ..config
    }
}

/// The queue to a master task, which both kinds of channel share
pub struct Requests<A: MasterApplication>(pub(crate) Channel<A>);

impl<A: MasterApplication> Clone for Requests<A> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<A: MasterApplication> std::fmt::Debug for Requests<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Requests").field(&self.0).finish()
    }
}

impl<A: MasterApplication> Requests<A> {
    /// Shut the master down
    pub fn shutdown(&self) {
        self.0.shutdown();
    }

    /// Enable the master's communication
    pub fn enable(&self) {
        self.0.enable();
    }

    /// Disable the master's communication
    pub fn disable(&self) {
        self.0.disable();
    }

    /// The master's decode level
    pub async fn get_decode_level(&self) -> Result<crate::decode::DecodeLevel, Shutdown> {
        self.0.get_decode_level().await
    }

    /// Remove the association with `address`
    pub async fn remove_association(&self, address: EndpointAddress) -> Result<(), Shutdown> {
        self.0.remove_association(address).await
    }
}

impl<A: MasterApplication> From<&MasterChannel<A>> for Requests<A> {
    fn from(channel: &MasterChannel<A>) -> Self {
        Self(channel.inner().clone())
    }
}

impl<A: MasterApplication> From<&UdpMasterChannel<A>> for Requests<A> {
    fn from(channel: &UdpMasterChannel<A>) -> Self {
        Self(channel.inner().clone())
    }
}

/// A handle to the association with `address` on the master `requests` reach, which the bindings
/// identify by address
pub fn association<A: MasterApplication>(
    address: EndpointAddress,
    requests: &Requests<A>,
) -> AssociationHandle<A> {
    AssociationHandle::new(address, requests.0.clone())
}

/// A handle to the poll with `serial` of the association with `address` on the master `requests`
/// reach, which the bindings identify by the address and the serial
///
/// The master checks at dispatch that the association has a poll with this serial.
pub fn poll<A: MasterApplication>(
    address: EndpointAddress,
    serial: u64,
    requests: &Requests<A>,
) -> PollHandle<A> {
    PollHandle::new(requests.0.clone(), PollId::from_raw_parts(address, serial))
}

/// The serial by which the bindings identify `poll`, with the address of its association
pub fn poll_id<A: MasterApplication>(poll: &PollHandle<A>) -> u64 {
    poll.id.serial()
}
