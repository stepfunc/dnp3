// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::Shutdown;
use crate::decode::DecodeLevel;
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

/// The bindings' one handle to a master, whose variant decides which kind of association it can add
#[derive(Debug)]
pub enum MasterHandle<A: MasterApplication> {
    /// A master on a TCP, TLS or serial channel
    Stream(MasterChannel<A>),
    /// A master on a UDP channel
    Udp(UdpMasterChannel<A>),
}

impl<A: MasterApplication> MasterHandle<A> {
    /// The queue to the master's task, which both kinds of channel have
    pub(super) fn inner(&self) -> &Channel<A> {
        match self {
            Self::Stream(channel) => channel.inner(),
            Self::Udp(channel) => channel.inner(),
        }
    }

    /// Shut the master down
    pub fn shutdown(&self) {
        self.inner().shutdown();
    }

    /// Enable the master's communication
    pub fn enable(&self) {
        self.inner().enable();
    }

    /// Disable the master's communication
    pub fn disable(&self) {
        self.inner().disable();
    }

    /// Set the master's decode level
    pub fn set_decode_level(&self, level: DecodeLevel) {
        self.inner().set_decode_level(level);
    }

    /// The master's decode level
    pub fn get_decode_level(&self) -> DecodeLevel {
        self.inner().get_decode_level()
    }

    /// Remove the association with `address`
    pub async fn remove_association(&self, address: EndpointAddress) -> Result<(), Shutdown> {
        self.inner().remove_association(address).await
    }
}

/// A handle to the association with `address` on `master`, which the bindings identify by
/// address
pub fn association<A: MasterApplication>(
    address: EndpointAddress,
    master: &MasterHandle<A>,
) -> AssociationHandle<A> {
    AssociationHandle::new(address, master.inner().clone())
}

/// A handle to the poll with `serial` of the association with `address` on `master`, which
/// the bindings identify by the address and the serial
///
/// The master checks at dispatch that the association has a poll with this serial.
pub fn poll<A: MasterApplication>(
    address: EndpointAddress,
    serial: u64,
    master: &MasterHandle<A>,
) -> PollHandle<A> {
    PollHandle::new(
        master.inner().clone(),
        PollId::from_raw_parts(address, serial),
    )
}

/// The serial by which the bindings identify `poll`, with the address of its association
pub fn poll_id<A: MasterApplication>(poll: &PollHandle<A>) -> u64 {
    poll.id.serial()
}
