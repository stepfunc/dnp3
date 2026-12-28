// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;

use dnp3_core::outstation::OutstationTransport;
use tracing::Instrument;

use crate::outstation::database::{Database, SharedDatabase};
use crate::outstation::session::task::ChannelSetup;
use crate::outstation::{
    OutstationApplication, OutstationChannel, OutstationChannelConfig, OutstationConfig,
    OutstationError, OutstationHandle,
};
use crate::tcp::client::ClientTask;
use crate::tcp::server_task::ServerRoute;
use crate::tcp::TcpClient;
use crate::udp::task::UdpTask;
use crate::udp::OutstationUdpConfig;

/// Builds an outstation channel: one or more outstations, each with its own link address,
/// database and application, sharing one connection to their master
///
/// Every outstation of the channel has an application of type `A`.
///
/// ```no_run
/// use std::time::SystemTime;
///
/// use dnp3::app::measurement::{BinaryInput, Flags, Time};
/// use dnp3::app::{NullListener, Timestamp};
/// use dnp3::link::{EndpointAddress, LinkErrorMode};
/// use dnp3::outstation::database::*;
/// use dnp3::outstation::*;
/// use dnp3::tcp::{AddressFilter, Server, TcpServer};
///
/// /// Handles the master's requests: by default, controls are refused
/// struct App;
///
/// impl OutstationApplication for App {}
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let mut database = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(100)));
/// database.add(0, Some(EventClass::Class1), BinaryInputConfig::default());
///
/// let (mut builder, channel) = OutstationBuilder::new(OutstationChannelConfig::default());
/// let config = OutstationConfig::new(EndpointAddress::try_new(1024)?);
/// let outstation = builder.add_outstation(config, database, App)?;
///
/// // listen for a master, which may have any address
/// let mut server = Server::new(TcpServer::new("0.0.0.0:20000".parse()?), LinkErrorMode::Close);
/// let channel_task = server.add_channel(builder, AddressFilter::Any, NullListener)?;
/// let (server_handle, server_task) = server.bind().await?;
/// tokio::spawn(channel_task.run());
/// tokio::spawn(server_task.run());
/// channel.enable();
///
/// // later, when the point changes: this also records an event
/// let now = Timestamp::try_from_system_time(SystemTime::now()).ok_or("clock before 1970")?;
/// outstation.transaction(|db| {
///     let value = BinaryInput::new(true, Flags::ONLINE, Time::Synchronized(now));
///     db.update(0, &value, UpdateOptions::detect_event())
/// });
/// # Ok(())
/// # }
/// ```
pub struct OutstationBuilder<A: OutstationApplication> {
    setup: ChannelSetup<A>,
    /// the channel each outstation's handle keeps running
    channel: OutstationChannel,
}

impl<A: OutstationApplication> std::fmt::Debug for OutstationBuilder<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutstationBuilder")
            .field("config", self.setup.config())
            .finish_non_exhaustive()
    }
}

/// An outstation channel bound to its transport, not yet running
///
/// It does nothing until [`OutstationTask::run`] is called and awaited.
#[must_use = "an OutstationTask does nothing unless you call .run()"]
pub struct OutstationTask<A: OutstationApplication> {
    setup: ChannelSetup<A>,
    phys: PhysLayerKind,
}

impl<A: OutstationApplication> std::fmt::Debug for OutstationTask<A> {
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

impl<A: OutstationApplication> OutstationBuilder<A> {
    /// Create a builder of a channel with `config`'s settings, and the handle that controls the
    /// channel
    ///
    /// The channel starts disabled: call [`OutstationChannel::enable`] to let it communicate,
    /// before or after its task runs.
    pub fn new(config: OutstationChannelConfig) -> (Self, OutstationChannel) {
        let (setup, channel) = ChannelSetup::new(config);
        let builder = Self {
            setup,
            channel: channel.clone(),
        };
        (builder, channel)
    }

    /// Add an outstation, whose `application` handles its requests, and return the handle to its
    /// database
    ///
    /// Fails if the channel already has an outstation with the same link address. The outstations
    /// are fixed once the channel's task is built: to change them, build a new channel.
    pub fn add_outstation(
        &mut self,
        config: OutstationConfig,
        database: Database,
        application: A,
    ) -> Result<OutstationHandle, OutstationError> {
        self.add_shared(config, SharedDatabase::new(database), application)
    }

    /// [`Self::add_outstation`], over a database that `application` may share
    pub(crate) fn add_shared(
        &mut self,
        config: OutstationConfig,
        database: SharedDatabase,
        application: A,
    ) -> Result<OutstationHandle, OutstationError> {
        self.setup
            .add_outstation(config, database.clone(), application)?;
        Ok(OutstationHandle::new(database, self.channel.clone()))
    }

    /// A channel that connects to a master over TCP, or TLS if the client has a TLS configuration
    pub fn tcp_client(self, client: TcpClient) -> OutstationTask<A> {
        self.into_task(PhysLayerKind::TcpClient(client))
    }

    /// A channel on a serial port, opened when the channel is enabled and reopened after it fails
    #[cfg(feature = "serial")]
    #[cfg_attr(docsrs, doc(cfg(feature = "serial")))]
    pub fn serial(self, port: crate::serial::SerialPort) -> OutstationTask<A> {
        self.into_task(PhysLayerKind::Serial(port, None))
    }

    /// A channel on a serial port that is already open, reopened by path after it fails
    #[cfg(feature = "serial")]
    #[cfg_attr(docsrs, doc(cfg(feature = "serial")))]
    pub fn open_serial(self, port: crate::serial::OpenSerialPort) -> OutstationTask<A> {
        self.into_task(PhysLayerKind::Serial(port.port, Some(port.stream)))
    }

    /// A channel on a UDP socket
    pub fn udp(self, config: OutstationUdpConfig) -> OutstationTask<A> {
        self.into_task(PhysLayerKind::Udp(config))
    }

    pub(crate) fn into_task(self, phys: PhysLayerKind) -> OutstationTask<A> {
        OutstationTask {
            setup: self.setup,
            phys,
        }
    }

    /// The handle that controls the channel
    pub(crate) fn channel(&self) -> &OutstationChannel {
        &self.channel
    }

    /// The settings of the channel, which apply when its task is built
    #[cfg_attr(
        not(feature = "ffi"),
        expect(
            dead_code,
            reason = "only the FFI bridge changes the settings after the builder is made"
        )
    )]
    pub(crate) fn config_mut(&mut self) -> &mut OutstationChannelConfig {
        &mut self.setup.config
    }
}

impl<A: OutstationApplication> OutstationTask<A> {
    /// The future that runs the channel
    ///
    /// It completes when the channel is shut down with [`OutstationChannel::shutdown`], or when
    /// the channel and every handle of its outstations have been dropped. A channel added to a
    /// [`Server`](crate::tcp::Server) also completes when the server stops or is dropped, and
    /// dropping its
    /// handles doesn't end it before then.
    ///
    /// The applications' callbacks run one at a time, on this task: while one runs, the channel
    /// sends and reads nothing for any of its outstations.
    ///
    /// The future is `Send` when the application and the futures its methods return are, so
    /// `tokio::spawn(task.run())` works for an ordinary application; one holding `!Send` state
    /// runs on a local executor instead.
    pub fn run(self) -> impl Future<Output = ()> {
        self.phys.run(self.setup)
    }
}

impl PhysLayerKind {
    // an `async fn` would add 152 bytes to the future of an outstation channel
    fn run<A: OutstationApplication>(self, setup: ChannelSetup<A>) -> impl Future<Output = ()> {
        async move {
            let session = setup.into_runner(self.transport());
            match self {
                Self::TcpClient(client) => {
                    let span = client_span(&client);
                    ClientTask::new(session, client)
                        .run()
                        .instrument(span)
                        .await
                }
                #[cfg(feature = "serial")]
                Self::Serial(port, held) => {
                    let span = tracing::info_span!("dnp3-outstation-serial", "port" = ?port.path);
                    crate::serial::task::SerialTask::new(port, held, session)
                        .run()
                        .instrument(span)
                        .await
                }
                Self::Udp(config) => {
                    let span =
                        tracing::info_span!("dnp3-outstation-udp", "endpoint" = ?config.local);
                    UdpTask::new(session, config.factory(), config.retry)
                        .run()
                        .instrument(span)
                        .await
                }
                Self::Server(route) => {
                    // it names no link address: a connection can carry several, as on a multi-drop
                    // line, so each session's span names its peer instead
                    let span = tracing::info_span!("dnp3-outstation-tcp");
                    route.into_adapter(session).run().instrument(span).await
                }
            }
        }
    }

    /// The transport of a channel on this physical layer
    fn transport(&self) -> OutstationTransport {
        match self {
            Self::TcpClient(client) => OutstationTransport::stream(client.link_error_mode),
            #[cfg(feature = "serial")]
            Self::Serial(..) => OutstationTransport::stream(crate::serial::LINK_ERROR_MODE),
            Self::Udp(config) => config.transport(),
            Self::Server(route) => OutstationTransport::stream(route.link_error_mode),
        }
    }
}

/// The span of an outstation's TCP or TLS client
fn client_span(client: &TcpClient) -> tracing::Span {
    let name = client.handler.endpoint_span_name();
    if client.is_tls() {
        tracing::info_span!("dnp3-outstation-tls-client", "endpoint" = ?name)
    } else {
        tracing::info_span!("dnp3-outstation-tcp-client", "endpoint" = ?name)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::app::measurement::{BinaryInput, Flags, Time};
    use crate::app::Period;
    use crate::link::LinkErrorMode;
    use crate::outstation::database::{
        Add, BinaryInputConfig, DatabaseConfig, EventBufferConfig, Update, UpdateInfo,
        UpdateOptions,
    };
    use crate::phys::PhysLayer;
    use crate::session::RoleSession;
    use crate::util::lifecycle::{RunError, StopReason};
    use crate::util::test_support::{outstation_config, watchdog, NullApplication};

    fn udp() -> OutstationUdpConfig {
        OutstationUdpConfig::new(
            "127.0.0.1:20000".parse().unwrap(),
            "127.0.0.1:20001".parse().unwrap(),
        )
    }

    fn empty_database() -> Database {
        Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(0)))
    }

    // catches a builder that gives its outstation's handle a new, empty database instead of the
    // one added; it also needs no runtime
    #[test]
    fn the_handle_reaches_the_points_of_the_database_added() {
        let mut database = empty_database();
        database.add(0, None, BinaryInputConfig::default());
        let (mut builder, _channel) = OutstationBuilder::new(OutstationChannelConfig::default());
        let handle = builder
            .add_outstation(outstation_config(1024, 1), database, NullApplication)
            .unwrap();
        let _task = builder.udp(udp());

        let value = BinaryInput::new(true, Flags::ONLINE, Time::synchronized(0));
        let updated = handle.transaction(|db| db.update(0, &value, UpdateOptions::no_event()));
        assert_ne!(updated, UpdateInfo::NoPoint);
    }

    // catches an outstation's handle that holds only its channel's run control, or nothing of the
    // channel: the task would end when the channel drops, though the handle lives
    #[tokio::test(start_paused = true)]
    async fn a_handle_keeps_its_channel_running_until_it_drops_too() {
        watchdog(async {
            let (mut builder, channel) = OutstationBuilder::new(OutstationChannelConfig::default());
            let handle = builder
                .add_outstation(
                    outstation_config(1024, 1),
                    empty_database(),
                    NullApplication,
                )
                .unwrap();
            let task = builder.udp(udp());
            channel.enable();
            let transport = OutstationTransport::stream(LinkErrorMode::Close);
            let mut session = task.setup.into_runner(transport);
            let (stream, _peer) = tokio::io::duplex(1024);
            let driver = tokio::spawn(async move {
                let phys = PhysLayer::duplex(stream);
                session.run(phys).await
            });

            drop(channel);
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(!driver.is_finished());
            drop(handle);
            assert_eq!(driver.await.unwrap(), RunError::Stop(StopReason::Shutdown));
        })
        .await;
    }

    // catches a builder that drops its write timeout, whose outstation would write with the
    // default: the session of the task it makes runs here over a stream that holds less than the
    // null unsolicited response it starts with, which no peer reads
    #[tokio::test(start_paused = true)]
    async fn the_write_timeout_set_on_the_builder_ends_a_write_that_outlasts_it() {
        watchdog(async {
            let limit = Duration::from_secs(2);
            let config =
                OutstationChannelConfig::default().write_timeout(Period::saturating(limit));
            let (mut builder, channel) = OutstationBuilder::new(config);
            builder
                .add_outstation(
                    outstation_config(1024, 1),
                    empty_database(),
                    NullApplication,
                )
                .unwrap();
            let task = builder.udp(udp());
            channel.enable();
            let transport = OutstationTransport::stream(LinkErrorMode::Close);
            let mut session = task.setup.into_runner(transport);
            let (stream, _peer) = tokio::io::duplex(4);
            let phys = PhysLayer::duplex(stream);

            let started = tokio::time::Instant::now();
            let err = session.run(phys).await;
            let timed_out = std::io::ErrorKind::TimedOut.into();
            assert_eq!(err, RunError::Io(timed_out));
            assert_eq!(started.elapsed(), limit);
        })
        .await;
    }
}
