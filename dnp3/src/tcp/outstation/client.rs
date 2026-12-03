// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use tracing::Instrument;

use crate::link::reader::LinkModes;
use crate::outstation::session::task::OutstationTask;
use crate::outstation::*;
use crate::phys::PhysAddr;
use crate::session::Session;
use crate::tcp::client::ClientTask;
use crate::tcp::TcpClient;
use crate::util::lifecycle::Enabled;

/// Spawn an outstation that connects to a master over TCP, or TLS if the client has a TLS
/// configuration. The task runs until it is shut down with
/// [`OutstationHandle::shutdown`](crate::outstation::OutstationHandle::shutdown) or every clone of the
/// returned handle is dropped.
///
/// The outstation starts disabled.
///
/// **Note**: This function may only be called from within the runtime itself, and panics otherwise.
/// Use Runtime::enter() if required.
pub fn spawn_outstation_tcp_client(
    client: TcpClient,
    config: OutstationConfig,
    application: Box<dyn OutstationApplication>,
    information: Box<dyn OutstationInformation>,
    control_handler: Box<dyn ControlHandler>,
) -> OutstationHandle {
    let (task, handle) = OutstationTask::create(
        Enabled::No,
        LinkModes::stream(client.link_error_mode),
        config,
        PhysAddr::None,
        application,
        information,
        control_handler,
    );
    let name = client.handler.endpoint_span_name();
    let span = if client.is_tls() {
        tracing::info_span!("dnp3-outstation-tls-client", "endpoint" = ?name)
    } else {
        tracing::info_span!("dnp3-outstation-tcp-client", "endpoint" = ?name)
    };
    let client = ClientTask::new(Session::outstation(task), client);
    tokio::spawn(async move { client.run().instrument(span).await });
    handle
}
