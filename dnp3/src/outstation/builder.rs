// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;

use tracing::Instrument;

use crate::decode::DecodeLevel;
use crate::link::LinkConfig;
use crate::outstation::database::{Database, DatabaseAccess, DatabaseConfig, DatabaseOwner};
use crate::outstation::session::task::{OutstationSetup, OutstationTask as Session};
use crate::outstation::{OutstationApplication, OutstationConfig, OutstationHandle};
use crate::phys::PhysAddr;
use crate::session::Session as AnySession;
use crate::tcp::client::ClientTask;
use crate::tcp::server_task::ServerRoute;
use crate::tcp::TcpClient;
use crate::udp::task::UdpTask;
use crate::udp::OutstationUdpConfig;
use crate::util::lifecycle::Enabled;

/// Builds an outstation from its configuration and database
///
/// Add the database's points with [`database`](Self::database), then give the builder a connection
/// to get the outstation's [`OutstationHandle`] and the [`OutstationTask`] that runs it, or add it
/// to a [`Server`](crate::tcp::Server).
pub struct OutstationBuilder {
    config: OutstationConfig,
    database: DatabaseOwner,
    decode_level: DecodeLevel,
}

impl std::fmt::Debug for OutstationBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutstationBuilder")
            .field("config", &self.config)
            .field("decode_level", &self.decode_level)
            .finish_non_exhaustive()
    }
}

/// An outstation bound to its connection, not yet running
///
/// [`run`](Self::run) takes the outstation's application and returns the future to spawn. Dropping
/// the task without running it shuts the outstation down: requests through its handle fail with
/// [`Shutdown`](crate::app::Shutdown).
#[must_use = "an OutstationTask does nothing unless you call .run()"]
pub struct OutstationTask {
    setup: OutstationSetup,
    phys: PhysLayerKind,
}

impl std::fmt::Debug for OutstationTask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutstationTask")
            .field("config", &self.setup.config)
            .finish_non_exhaustive()
    }
}

pub(crate) enum PhysLayerKind {
    TcpClient(TcpClient),
    #[cfg(feature = "serial")]
    Serial(
        crate::serial::SerialPort,
        Option<tokio_serial::SerialStream>,
    ),
    Udp(OutstationUdpConfig),
    Server(ServerRoute),
}

impl OutstationBuilder {
    /// An outstation configured by `config`, with an empty database configured by `database`
    pub fn new(config: OutstationConfig, database: DatabaseConfig) -> Self {
        Self {
            config,
            database: DatabaseOwner::new(database),
            decode_level: DecodeLevel::nothing(),
        }
    }

    /// Change the outstation's database, such as to add its points, before it exists
    #[must_use]
    pub fn database(mut self, setup: impl FnOnce(&mut Database)) -> Self {
        self.database.with_database(setup);
        self
    }

    /// Initial decode level (default: [`DecodeLevel::nothing`])
    #[must_use]
    pub fn decode_level(self, value: DecodeLevel) -> Self {
        Self {
            decode_level: value,
            ..self
        }
    }

    /// An outstation that connects to a master over TCP, or TLS if the client has a TLS
    /// configuration
    ///
    /// It starts disabled: call [`OutstationHandle::enable`] to start connecting.
    pub fn tcp_client(self, client: TcpClient) -> (OutstationHandle, OutstationTask) {
        self.into_task(PhysLayerKind::TcpClient(client))
    }

    /// An outstation on a serial port, opened when the task runs and reopened after it fails
    #[cfg(feature = "serial")]
    pub fn serial(self, port: crate::serial::SerialPort) -> (OutstationHandle, OutstationTask) {
        self.into_task(PhysLayerKind::Serial(port, None))
    }

    /// An outstation on a serial port that is already open, reopened by path after it fails
    #[cfg(feature = "serial")]
    pub fn open_serial(
        self,
        port: crate::serial::OpenSerialPort,
    ) -> (OutstationHandle, OutstationTask) {
        self.into_task(PhysLayerKind::Serial(port.port, Some(port.stream)))
    }

    /// An outstation on a UDP socket
    pub fn udp(self, config: OutstationUdpConfig) -> (OutstationHandle, OutstationTask) {
        self.into_task(PhysLayerKind::Udp(config))
    }

    pub(crate) fn into_task(self, phys: PhysLayerKind) -> (OutstationHandle, OutstationTask) {
        let (setup, handle) = OutstationSetup::new(self.config, self.database, self.decode_level);
        (handle, OutstationTask { setup, phys })
    }
}

impl OutstationTask {
    /// The future that runs the outstation with its application
    ///
    /// It completes when the outstation is shut down with [`OutstationHandle::shutdown`], or when
    /// every clone of its handle has been dropped. An outstation added to a
    /// [`Server`](crate::tcp::Server) also completes when the server stops or is dropped, and the
    /// server holds a clone of its handle until then.
    ///
    /// The future is `Send` when the application and the futures its methods return are, so
    /// `tokio::spawn(task.run(app))` works for an ordinary application; one holding `!Send` state
    /// runs on a local executor instead.
    pub fn run<A: OutstationApplication>(self, application: A) -> impl Future<Output = ()> {
        self.phys.run(self.setup, application)
    }
}

impl PhysLayerKind {
    #[expect(
        clippy::manual_async_fn,
        reason = "an async fn's future holds `self` twice, as its argument and as a local"
    )]
    fn run<A: OutstationApplication>(
        self,
        setup: OutstationSetup,
        application: A,
    ) -> impl Future<Output = ()> {
        async move {
            match self {
                Self::TcpClient(client) => {
                    let name = client.handler.endpoint_span_name();
                    let span = if client.is_tls() {
                        tracing::info_span!("dnp3-outstation-tls-client", "endpoint" = ?name)
                    } else {
                        tracing::info_span!("dnp3-outstation-tcp-client", "endpoint" = ?name)
                    };
                    let link_config = LinkConfig::stream(client.link_error_mode);
                    let session =
                        session(Enabled::No, link_config, PhysAddr::NONE, setup, application);
                    ClientTask::new(AnySession::new(session), client)
                        .run()
                        .instrument(span)
                        .await
                }
                #[cfg(feature = "serial")]
                Self::Serial(port, held) => {
                    let span = tracing::info_span!("dnp3-outstation-serial", "port" = ?port.path);
                    let session = session(
                        Enabled::Yes,
                        LinkConfig::serial(),
                        PhysAddr::NONE,
                        setup,
                        application,
                    );
                    crate::serial::task::SerialTask::new(port, held, AnySession::new(session))
                        .run()
                        .instrument(span)
                        .await
                }
                Self::Udp(config) => {
                    let span =
                        tracing::info_span!("dnp3-outstation-udp", "endpoint" = ?config.local);
                    // the session is made in a block, which keeps the future from holding it
                    // beside the task it moves into
                    let task = {
                        let remote = PhysAddr::from(config.remote);
                        let session = session(
                            Enabled::Yes,
                            config.link_config(),
                            remote,
                            setup,
                            application,
                        );
                        UdpTask::new(AnySession::new(session), config.factory(), config.retry)
                    };
                    task.run().instrument(span).await
                }
                Self::Server(route) => {
                    // as above, a block keeps the borrowed session out of the future
                    let (adapter, span) = {
                        let session = session(
                            Enabled::Yes,
                            route.link_config,
                            PhysAddr::NONE,
                            setup,
                            application,
                        );
                        let span = route.span(session.outstation_address().raw_value());
                        (route.into_adapter(session), span)
                    };
                    adapter.run().instrument(span).await
                }
            }
        }
    }
}

fn session<A: OutstationApplication>(
    enabled: Enabled,
    link_config: LinkConfig,
    remote: PhysAddr,
    setup: OutstationSetup,
    application: A,
) -> Session<A> {
    Session::with_transport(enabled, link_config, remote, setup, application)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::measurement::{BinaryInput, Flags, Time};
    use crate::outstation::database::{
        Add, BinaryInputConfig, EventBufferConfig, Update, UpdateOptions,
    };
    use crate::util::test_support::outstation_config;

    // catches a builder that gives its outstation a new, empty database instead of the one filled
    // through it; it also needs no runtime
    #[test]
    fn the_handle_reaches_the_points_added_through_the_builder() {
        let database = DatabaseConfig::new(EventBufferConfig::all_types(0));
        let udp = OutstationUdpConfig::new(
            "127.0.0.1:20000".parse().unwrap(),
            "127.0.0.1:20001".parse().unwrap(),
        );
        let (handle, _task) = OutstationBuilder::new(outstation_config(1024, 1), database)
            .database(|db| {
                db.add(0, None, BinaryInputConfig::default());
            })
            .udp(udp);

        let value = BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0));
        assert!(handle.transaction(|db| db.update(0, &value, UpdateOptions::no_event())));
    }
}
