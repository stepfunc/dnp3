// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::outstation::database::Database;
use crate::outstation::database::DatabaseConfig;
use dnp3_core::outstation::OutstationTransport;
use std::future::Future;

use tracing::Instrument;

use crate::app::Timeout;
use crate::decode::DecodeLevel;
use crate::outstation::session::task::OutstationSetup;
use crate::outstation::{OutstationApplication, OutstationConfig, OutstationHandle};
use crate::phys::DEFAULT_WRITE_TIMEOUT;
use crate::tcp::client::ClientTask;
use crate::tcp::server_task::ServerRoute;
use crate::tcp::TcpClient;
use crate::udp::task::UdpTask;
use crate::udp::OutstationUdpConfig;

/// Builds an outstation from its configuration and database
///
/// Add the database's points with [`database`](Self::database), then give the builder a connection
/// to get the outstation's [`OutstationHandle`] and the [`OutstationTask`] that runs it, or add it
/// to a [`Server`](crate::tcp::Server).
///
/// The outstation starts disabled, whatever it runs on: call [`OutstationHandle::enable`] to let
/// it communicate, before or after its task runs.
pub struct OutstationBuilder {
    config: OutstationConfig,
    database: Database,
    decode_level: DecodeLevel,
    write_timeout: Timeout,
}

impl std::fmt::Debug for OutstationBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutstationBuilder")
            .field("config", &self.config)
            .field("decode_level", &self.decode_level)
            .field("write_timeout", &self.write_timeout)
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
            .field("config", self.setup.config())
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
            database: Database::new(database),
            decode_level: DecodeLevel::nothing(),
            write_timeout: DEFAULT_WRITE_TIMEOUT,
        }
    }

    /// Change the outstation's database, such as to add its points, before it exists
    #[must_use]
    pub fn database(mut self, setup: impl FnOnce(&mut Database)) -> Self {
        setup(&mut self.database);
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

    /// How long the outstation waits for one write to its channel to complete (default: 30
    /// seconds)
    ///
    /// A write takes this long only when the master has stopped reading, or a serial line has
    /// stalled. It then fails, which ends the session as any I/O failure does, and the outstation
    /// retries as it does after one.
    #[must_use]
    pub fn write_timeout(self, value: Timeout) -> Self {
        Self {
            write_timeout: value,
            ..self
        }
    }

    /// An outstation that connects to a master over TCP, or TLS if the client has a TLS
    /// configuration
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
        let (setup, handle) = OutstationSetup::new(
            self.config,
            self.database,
            self.decode_level,
            self.write_timeout,
        );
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

                    let session = setup.into_task(
                        OutstationTransport::stream(client.link_error_mode),
                        application,
                    );
                    ClientTask::new(session, client)
                        .run()
                        .instrument(span)
                        .await
                }
                #[cfg(feature = "serial")]
                Self::Serial(port, held) => {
                    let span = tracing::info_span!("dnp3-outstation-serial", "port" = ?port.path);
                    let session = setup.into_task(
                        OutstationTransport::stream(crate::serial::LINK_ERROR_MODE),
                        application,
                    );
                    crate::serial::task::SerialTask::new(port, held, session)
                        .run()
                        .instrument(span)
                        .await
                }
                Self::Udp(config) => {
                    let span =
                        tracing::info_span!("dnp3-outstation-udp", "endpoint" = ?config.local);
                    let session = setup.into_task(config.transport(), application);
                    UdpTask::new(session, config.factory(), config.retry)
                        .run()
                        .instrument(span)
                        .await
                }
                Self::Server(route) => {
                    // a block keeps the borrowed session out of the future
                    let (adapter, span) = {
                        let session = setup.into_task(
                            OutstationTransport::stream(route.link_error_mode),
                            application,
                        );
                        let span = route.span();
                        (route.into_adapter(session), span)
                    };
                    adapter.run().instrument(span).await
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use dnp3_core::driver::IoFault;

    use super::*;
    use crate::app::measurement::{BinaryInput, Flags, Time};
    use crate::link::LinkErrorMode;
    use crate::outstation::database::{
        Add, BinaryInputConfig, EventBufferConfig, Update, UpdateInfo, UpdateOptions,
    };
    use crate::phys::PhysLayer;
    use crate::util::lifecycle::RunError;
    use crate::util::test_support::{outstation_config, watchdog, NullApplication};

    fn udp() -> OutstationUdpConfig {
        OutstationUdpConfig::new(
            "127.0.0.1:20000".parse().unwrap(),
            "127.0.0.1:20001".parse().unwrap(),
        )
    }

    // catches a builder that gives its outstation a new, empty database instead of the one filled
    // through it; it also needs no runtime
    #[test]
    fn the_handle_reaches_the_points_added_through_the_builder() {
        let database = DatabaseConfig::new(EventBufferConfig::all_classes(0));
        let (handle, _task) = OutstationBuilder::new(outstation_config(1024, 1), database)
            .database(|db| {
                db.add(0, None, BinaryInputConfig::default());
            })
            .udp(udp());

        let value = BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0));
        let updated = handle.transaction(|db| db.update(0, &value, UpdateOptions::no_event()));
        assert_ne!(updated, UpdateInfo::NoPoint);
    }

    // catches a builder that drops its write timeout, whose outstation would write with the
    // default: the session of the task it makes runs here over a stream that holds less than the
    // null unsolicited response it starts with, which no peer reads
    #[tokio::test(start_paused = true)]
    async fn the_write_timeout_set_on_the_builder_ends_a_write_that_outlasts_it() {
        watchdog(async {
            let limit = Duration::from_secs(2);
            let database = DatabaseConfig::new(EventBufferConfig::all_classes(0));
            let (handle, task) = OutstationBuilder::new(outstation_config(1024, 1), database)
                .write_timeout(Timeout::from_duration(limit).unwrap())
                .udp(udp());
            handle.enable();
            let transport = OutstationTransport::stream(LinkErrorMode::Close);
            let mut session = task.setup.into_task(transport, NullApplication);
            let (stream, _peer) = tokio::io::duplex(4);
            let mut phys = PhysLayer::duplex(stream);

            let started = tokio::time::Instant::now();
            let err = session.run(&mut phys, None).await;
            let timed_out = IoFault::from(std::io::ErrorKind::TimedOut);
            assert_eq!(err, RunError::Io(timed_out));
            assert_eq!(started.elapsed(), limit);
        })
        .await;
    }
}
