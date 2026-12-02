// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::time::Duration;

use tracing::Instrument;

use crate::app::{Listener, RetryStrategy};
use crate::link::reader::LinkModes;
use crate::master::session::task::MasterTask;
use crate::master::*;
use crate::serial::{PortState, SerialSettings};
use crate::session::Session;
use crate::util::lifecycle::Enabled;

/// Spawn a master task onto the `Tokio` runtime. The task runs until it is shut down with
/// [`MasterChannel::shutdown`](crate::master::MasterChannel::shutdown), or until the returned
/// handle and every `AssociationHandle` created from it are dropped.
///
/// **Note**: This function may only be called from within the runtime itself, and panics otherwise.
/// Use Runtime::enter() if required.
pub fn spawn_master_serial(
    config: MasterChannelConfig,
    path: &str,
    serial_settings: SerialSettings,
    retry_delay: Duration,
    listener: Box<dyn Listener<PortState>>,
) -> MasterChannel {
    let log_path = path.to_owned();
    let (channel, rx) = MasterChannel::create(MasterChannelType::Stream, config.request_queue_size);
    let task = MasterTask::new(Enabled::No, LinkModes::serial(), config, rx);
    let serial = super::task::SerialTask::new(
        path,
        serial_settings,
        Session::master(task),
        RetryStrategy::new(retry_delay, retry_delay),
        listener,
    );
    let future = async move {
        serial
            .run()
            .instrument(tracing::info_span!("dnp3-master-serial", "port" = ?log_path))
            .await;
    };
    tokio::spawn(future);
    channel
}
