// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::link::reader::LinkModes;
use crate::link::{LinkErrorMode, LinkReadMode};
use crate::master::session::task::MasterTask;
use crate::master::{MasterChannel, MasterChannelConfig, MasterChannelType};
use crate::session::Session;
use crate::udp::factory::UdpFactory;
use crate::udp::task::UdpTask;
use crate::util::lifecycle::Enabled;

use crate::app::Timeout;
use std::net::SocketAddr;
use tracing::Instrument;

/// Spawn a UDP master task onto the `Tokio` runtime. The task runs until it is shut down with
/// [`MasterChannel::shutdown`](crate::master::MasterChannel::shutdown), or until the returned
/// handle and every `AssociationHandle` created from it are dropped.
///
/// **Note**: This function may only be called from within the runtime itself, and panics otherwise.
/// Use Runtime::enter() if required.
pub fn spawn_master_udp(
    local_endpoint: SocketAddr,
    read_mode: LinkReadMode,
    retry_delay: Timeout,
    config: MasterChannelConfig,
) -> MasterChannel {
    let (channel, rx) = MasterChannel::create(MasterChannelType::Udp, config.request_queue_size);
    let link_modes = LinkModes {
        error_mode: LinkErrorMode::Discard,
        read_mode,
    };

    let session = Session::master(MasterTask::new(Enabled::No, link_modes, config, rx));
    let task = UdpTask {
        session,
        factory: UdpFactory::bound(local_endpoint),
        retry_delay,
    };
    let future = async move {
        task.run()
            .instrument(tracing::info_span!("dnp3-master-udp", "endpoint" = ?local_endpoint))
            .await;
    };

    tokio::spawn(future);
    channel
}
