// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;

use tracing::Instrument;

use super::association::{AssociationEntry, AssociationMap};
use super::handler::UdpMasterChannel;
use super::handler::{AssociationHandle, Channel, MasterChannel, MasterChannelConfig};
use super::messages::Message;
use super::poll::PollHandle;
use super::promise::PromiseFamily;
use super::request::{PollRequest, ReadRequest};
use super::session::core::MasterCore;
use super::session::task::MasterTask as InnerMasterTask;
use super::{AssociationConfig, AssociationError, MasterApplication};
use crate::app::Period;
use crate::link::{EndpointAddress, LinkConfig, LinkErrorMode};
use crate::phys::PhysAddr;
use crate::session::Session;
use crate::tcp::client::ClientTask;
use crate::tcp::TcpClient;
use crate::transport::real::reader::ReceiveConfig;
use crate::transport::FragmentAddr;
use crate::udp::factory::UdpFactory;
use crate::udp::task::UdpTask;
use crate::udp::UdpEndpoint;
use crate::util::channel::RequestReceiver;
use crate::util::clock::{MonotonicTime, Now, TokioClock};
use crate::util::lifecycle::Enabled;

/// Builds a master on a stream-based channel (TCP, TLS or serial)
///
/// [`MasterBuilder::new`] returns the builder and the [`MasterChannel`] that controls the master.
/// Add associations and their polls, then give the builder a connection to get a [`MasterTask`].
/// Requests made through the channel before the task runs wait for it.
///
/// Every association of the master has an application of type `A`.
///
/// The master shuts down once the channel and every handle made from it, including association
/// and poll handles, have been dropped, so keep at least one of them for as long as the master
/// should run.
pub struct MasterBuilder<A: MasterApplication> {
    channel: Channel<A>,
    setup: Setup<A>,
}

impl<A: MasterApplication> std::fmt::Debug for MasterBuilder<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasterBuilder")
            .field("config", &self.setup.config)
            .finish_non_exhaustive()
    }
}

/// Builds a master on a UDP channel
///
/// Like [`MasterBuilder`], except that each association also names the outstation's UDP address.
pub struct UdpMasterBuilder<A: MasterApplication> {
    channel: Channel<A>,
    setup: Setup<A>,
}

impl<A: MasterApplication> std::fmt::Debug for UdpMasterBuilder<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UdpMasterBuilder")
            .field("config", &self.setup.config)
            .finish_non_exhaustive()
    }
}

/// Adds polls to an association before the master runs
///
/// Returned by [`MasterBuilder::add_association`] and [`UdpMasterBuilder::add_association`]. It
/// borrows the builder; [`into_handle`](Self::into_handle) releases it. Dropping it keeps the
/// association; the master still shuts down once its channel and every handle are dropped.
#[must_use = "the association is added either way; call .into_handle() to keep a handle to it"]
pub struct AssociationBuilder<'a, A: MasterApplication> {
    handle: AssociationHandle<A>,
    entry: AssociationEntry<'a, A, PromiseFamily>,
}

impl<A: MasterApplication> std::fmt::Debug for AssociationBuilder<'_, A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssociationBuilder")
            .field("address", &self.handle.address())
            .finish_non_exhaustive()
    }
}

/// A master bound to its connection, not yet running
///
/// [`run`](Self::run) returns the future to spawn. Dropping the task without running it shuts the
/// master down: requests waiting for it fail with [`Shutdown`](crate::app::Shutdown).
#[must_use = "a MasterTask does nothing unless you call .run()"]
pub struct MasterTask<A: MasterApplication> {
    setup: Setup<A>,
    phys: PhysLayerKind,
}

impl<A: MasterApplication> std::fmt::Debug for MasterTask<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasterTask")
            .field("config", &self.setup.config)
            .finish_non_exhaustive()
    }
}

/// What a master builder gathers before it has a connection: the associations and polls added to
/// it, whose timers start when the master does, and what the core the master runs is built with
/// once it runs
struct Setup<A: MasterApplication> {
    rx: RequestReceiver<Message<A>>,
    config: MasterChannelConfig,
    enabled: Enabled,
    associations: AssociationMap<A, PromiseFamily>,
}

/// The time associations and polls are added at before the master runs. The core ignores it until
/// it starts, so their timers start when the master runs, on a clock created in its runtime
const BEFORE_RUN: Now = Now {
    monotonic: MonotonicTime::from_elapsed(Duration::ZERO),
    wall: None,
};

enum PhysLayerKind {
    Tcp(TcpClient),
    #[cfg(feature = "serial")]
    Serial(
        crate::serial::SerialPort,
        Option<tokio_serial::SerialStream>,
    ),
    Udp(UdpEndpoint),
}

impl<A: MasterApplication> MasterBuilder<A> {
    /// Create a builder and the channel that controls its master
    ///
    /// The master starts disabled unless [`enable`](Self::enable) is called.
    pub fn new(config: MasterChannelConfig) -> (Self, MasterChannel<A>) {
        let (channel, rx) = MasterChannel::create(config.request_queue_size);
        let builder = Self {
            channel: channel.inner().clone(),
            setup: Setup::new(config, rx),
        };
        (builder, channel)
    }

    /// Start the master enabled, so it communicates as soon as it runs
    pub fn enable(&mut self) {
        self.setup.enabled = Enabled::Yes;
    }

    /// Add an association, whose application `app` receives its measurements and events, and
    /// return a builder for its polls
    ///
    /// Fails if the master already has an association with `address`.
    pub fn add_association(
        &mut self,
        address: EndpointAddress,
        config: AssociationConfig,
        app: A,
    ) -> Result<AssociationBuilder<'_, A>, AssociationError> {
        let address = FragmentAddr {
            link: address,
            phys: PhysAddr::NONE,
        };
        self.setup
            .add_association(&self.channel, address, config, app)
    }

    /// A master that connects over TCP, or TLS if the client has a TLS configuration
    pub fn tcp_client(self, client: TcpClient) -> MasterTask<A> {
        self.setup.into_task(PhysLayerKind::Tcp(client))
    }

    /// A master on a serial port, opened when the task runs
    #[cfg(feature = "serial")]
    pub fn serial(self, port: crate::serial::SerialPort) -> MasterTask<A> {
        self.setup.into_task(PhysLayerKind::Serial(port, None))
    }

    /// A master on a serial port that is already open
    #[cfg(feature = "serial")]
    pub fn open_serial(self, port: crate::serial::OpenSerialPort) -> MasterTask<A> {
        self.setup
            .into_task(PhysLayerKind::Serial(port.port, Some(port.stream)))
    }
}

impl<A: MasterApplication> UdpMasterBuilder<A> {
    /// Create a builder and the channel that controls its master
    ///
    /// The master starts disabled unless [`enable`](Self::enable) is called.
    pub fn new(config: MasterChannelConfig) -> (Self, UdpMasterChannel<A>) {
        let (channel, rx) = UdpMasterChannel::create(config.request_queue_size);
        let builder = Self {
            channel: channel.inner().clone(),
            setup: Setup::new(config, rx),
        };
        (builder, channel)
    }

    /// Start the master enabled, so it communicates as soon as it runs
    pub fn enable(&mut self) {
        self.setup.enabled = Enabled::Yes;
    }

    /// Add an association with the outstation at `destination`, whose application `app` receives
    /// its measurements and events, and return a builder for its polls
    ///
    /// Fails if the master already has an association with `address`.
    pub fn add_association(
        &mut self,
        address: EndpointAddress,
        destination: SocketAddr,
        config: AssociationConfig,
        app: A,
    ) -> Result<AssociationBuilder<'_, A>, AssociationError> {
        let address = FragmentAddr {
            link: address,
            phys: PhysAddr::from(destination),
        };
        self.setup
            .add_association(&self.channel, address, config, app)
    }

    /// A master on a UDP socket
    pub fn udp(self, endpoint: UdpEndpoint) -> MasterTask<A> {
        self.setup.into_task(PhysLayerKind::Udp(endpoint))
    }
}

impl<A: MasterApplication> AssociationBuilder<'_, A> {
    /// Add a periodic poll, whose timer starts when the master runs. A `period` under 1 ms is
    /// treated as 1 ms.
    ///
    /// A poll whose request doesn't fit in the master's transmit buffer fails the first time it runs
    /// and is never run again.
    ///
    /// Requests made through the returned handle wait for the master to run.
    pub fn add_poll(&mut self, request: ReadRequest, period: Duration) -> PollHandle<A> {
        let request = PollRequest::from(request);
        let id = self
            .entry
            .add_poll(request, Period::saturating(period), BEFORE_RUN);
        self.handle.poll(id)
    }

    /// The handle to the association, releasing the builder's borrow
    pub fn into_handle(self) -> AssociationHandle<A> {
        self.handle
    }
}

impl<A: MasterApplication> MasterTask<A> {
    /// The future that runs the master
    ///
    /// When it is first polled, it starts the timers of the associations added to the builder,
    /// such as those of their polls. It completes when the master is shut down with
    /// [`MasterChannel::shutdown`], or when the channel and every handle made from it have been
    /// dropped.
    ///
    /// The future is `Send` when the application, its readers and the futures their methods return
    /// are, so `tokio::spawn(task.run())` works for an ordinary application; one holding `!Send`
    /// state runs on a local executor instead.
    pub fn run(self) -> impl Future<Output = ()> {
        self.phys.run(self.setup)
    }
}

impl<A: MasterApplication> Setup<A> {
    fn new(config: MasterChannelConfig, rx: RequestReceiver<Message<A>>) -> Self {
        Self {
            rx,
            config,
            enabled: Enabled::No,
            associations: AssociationMap::new(),
        }
    }

    fn add_association(
        &mut self,
        channel: &Channel<A>,
        address: FragmentAddr,
        config: AssociationConfig,
        app: A,
    ) -> Result<AssociationBuilder<'_, A>, AssociationError> {
        let entry = self
            .associations
            .register(address, config, app, BEFORE_RUN)?;
        Ok(AssociationBuilder {
            handle: AssociationHandle::new(address.link, channel.clone()),
            entry,
        })
    }

    fn into_task(self, phys: PhysLayerKind) -> MasterTask<A> {
        MasterTask { setup: self, phys }
    }

    /// The master task, running a core built with the associations, whose timers start now,
    /// receiving as `receive` says. It's built here, in the first poll of the master's future, so
    /// the future holds the core once
    fn into_inner(self, receive: ReceiveConfig) -> InnerMasterTask<A> {
        let core = MasterCore::new(&self.config.master, receive, self.associations);
        InnerMasterTask::with_core(self.enabled, TokioClock::new(), core, self.config, self.rx)
    }
}

impl PhysLayerKind {
    /// How the master receives on this physical layer
    fn receive_config(&self) -> ReceiveConfig {
        match self {
            Self::Tcp(client) => ReceiveConfig::stream(LinkConfig::stream(client.link_error_mode)),
            #[cfg(feature = "serial")]
            Self::Serial(..) => ReceiveConfig::stream(LinkConfig::serial()),
            Self::Udp(endpoint) => ReceiveConfig::udp(LinkConfig {
                error_mode: LinkErrorMode::Discard,
                read_mode: endpoint.read_mode,
            }),
        }
    }

    #[expect(
        clippy::manual_async_fn,
        reason = "an async fn's future holds `self` twice, as its argument and as a local"
    )]
    fn run<A: MasterApplication>(self, setup: Setup<A>) -> impl Future<Output = ()> {
        async move {
            let session = Session::new(setup.into_inner(self.receive_config()));
            match self {
                Self::Tcp(client) => {
                    let name = client.handler.endpoint_span_name();
                    let span = if client.is_tls() {
                        tracing::info_span!("dnp3-master-tls-client", "endpoint" = ?name)
                    } else {
                        tracing::info_span!("dnp3-master-tcp-client", "endpoint" = ?name)
                    };
                    ClientTask::new(session, client)
                        .run()
                        .instrument(span)
                        .await
                }
                #[cfg(feature = "serial")]
                Self::Serial(port, held) => {
                    let span = tracing::info_span!("dnp3-master-serial", "port" = ?port.path);
                    crate::serial::task::SerialTask::new(port, held, session)
                        .run()
                        .instrument(span)
                        .await
                }
                Self::Udp(endpoint) => {
                    let span = tracing::info_span!("dnp3-master-udp", "endpoint" = ?endpoint.local);
                    UdpTask::new(session, UdpFactory::bound(endpoint.local), endpoint.retry)
                        .run()
                        .instrument(span)
                        .await
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{FunctionCode, Listener, MaybeAsync, Sequence, Shutdown, Timeout};
    use crate::link::constant::{MAX_APP_BYTES_PER_FRAME, MAX_LINK_FRAME_LENGTH};
    use crate::link::{test_data, LinkReadMode, LinkRole};
    use crate::master::messages::Message;
    use crate::master::poll::{PollId, PollMsg};
    use crate::master::test_fixtures::{null, NullHandler};
    use crate::master::tests::harness::requests::{disable_unsol_request, empty_response};
    use crate::master::{Classes, EventClasses, NoReader, ReadHandler, TaskType};
    use crate::tcp::{ClientConnectionHandler, ClientState, EndpointList};
    use crate::transport::real::sequence::Sequence as TransportSequence;
    use crate::transport::real::writer::fragment_frames;
    use crate::util::test_support::watchdog;

    const MASTER: EndpointAddress = EndpointAddress::raw(1);
    const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);
    use std::marker::PhantomData;
    use tokio::net::TcpListener;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

    struct ChannelListener<T> {
        tx: tokio::sync::mpsc::UnboundedSender<T>,
    }

    impl<T: Send + Sync + 'static> Listener<T> for ChannelListener<T> {
        fn update(&mut self, value: T) -> MaybeAsync<()> {
            // the test may already have stopped listening
            drop(self.tx.send(value));
            MaybeAsync::ready(())
        }
    }

    fn channel_listener<T: Send + Sync + 'static>() -> (
        Box<dyn Listener<T>>,
        tokio::sync::mpsc::UnboundedReceiver<T>,
    ) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (Box::new(ChannelListener { tx }), rx)
    }

    struct NeverConnect {
        _not_constructible: PhantomData<()>,
    }

    impl NeverConnect {
        fn create() -> Box<dyn ClientConnectionHandler> {
            Box::new(Self {
                _not_constructible: PhantomData,
            })
        }
    }

    impl ClientConnectionHandler for NeverConnect {
        fn endpoint_span_name(&self) -> String {
            "test".to_string()
        }

        fn disconnected(&mut self, _: SocketAddr, _: Option<&str>) -> Duration {
            Duration::from_secs(60)
        }

        fn next(&mut self) -> Result<crate::tcp::ConnectionInfo, Duration> {
            Err(Duration::from_secs(60))
        }
    }

    fn endpoint(value: u16) -> EndpointAddress {
        EndpointAddress::try_new(value).unwrap()
    }

    fn config() -> MasterChannelConfig {
        MasterChannelConfig::new(crate::master::MasterConfig::new(endpoint(1)))
    }

    fn add_stream_association(
        builder: &mut MasterBuilder<NullHandler>,
        address: EndpointAddress,
    ) -> Result<AssociationBuilder<'_, NullHandler>, AssociationError> {
        builder.add_association(address, AssociationConfig::quiet(), null())
    }

    #[tokio::test]
    async fn preconfigured_poll_handle_targets_parent_builder() {
        let (mut builder, _channel) = MasterBuilder::new(config());
        let address = endpoint(1024);

        let mut association = add_stream_association(&mut builder, address).unwrap();
        let poll = association.add_poll(
            ReadRequest::new().add_classes(crate::master::Classes::all()),
            Duration::from_secs(5),
        );
        let handle = association.into_handle();

        assert_eq!(handle.address(), address);
        poll.demand().await.unwrap();

        match builder.setup.rx.receive().await.unwrap() {
            Message::Poll(PollMsg::Demand(id)) => assert_eq!(id, poll.id),
            _ => panic!("expected a poll message"),
        }
    }

    // catches poll serials numbered per association, from 0 for each, which would give the polls
    // of two associations the same serial
    #[test]
    fn polls_of_two_associations_added_before_the_run_get_distinct_ids() {
        let (mut builder, _channel) = MasterBuilder::new(config());
        let mut ids = Vec::new();
        for address in [endpoint(2048), endpoint(1024)] {
            let mut association = add_stream_association(&mut builder, address).unwrap();
            let poll = association.add_poll(class0(), Duration::from_secs(10));
            ids.push(poll.id);
        }

        assert_eq!(
            ids,
            [
                PollId {
                    address: endpoint(2048),
                    serial: 0
                },
                PollId {
                    address: endpoint(1024),
                    serial: 1
                }
            ]
        );
    }

    #[test]
    fn duplicate_address_fails_before_a_scoped_builder_is_returned() {
        let (mut builder, _channel) = MasterBuilder::new(config());
        let address = endpoint(1024);

        let association = add_stream_association(&mut builder, address).unwrap();
        let _handle = association.into_handle();

        assert_eq!(
            add_stream_association(&mut builder, address).unwrap_err(),
            crate::master::error::AssociationErrorKind::DuplicateAddress(address).into()
        );
    }

    #[tokio::test]
    async fn enabled_tcp_task_does_not_report_disabled() {
        let (mut builder, channel) = MasterBuilder::<NullHandler>::new(config());
        builder.enable();
        let (listener, mut states) = channel_listener();
        let task =
            builder.tcp_client(TcpClient::with_handler(NeverConnect::create()).listener(listener));

        let join = tokio::spawn(task.run());
        assert_eq!(states.recv().await, Some(ClientState::Connecting));

        drop(channel);
        join.await.unwrap();
    }

    #[tokio::test]
    async fn disabled_tcp_task_reports_disabled() {
        let (builder, channel) = MasterBuilder::<NullHandler>::new(config());
        let (listener, mut states) = channel_listener();
        let task =
            builder.tcp_client(TcpClient::with_handler(NeverConnect::create()).listener(listener));

        let join = tokio::spawn(task.run());
        assert_eq!(states.recv().await, Some(ClientState::Disabled));

        drop(channel);
        join.await.unwrap();
    }

    /// Reports the start of each task as the address of the association it's for
    struct TaskStarts {
        address: EndpointAddress,
        starts: UnboundedSender<(EndpointAddress, TaskType)>,
    }

    impl ReadHandler for TaskStarts {}

    impl MasterApplication for TaskStarts {
        type RequestReader = NoReader;
        type FileReader = NoReader;

        fn on_task_start(&mut self, task_type: TaskType, _: FunctionCode, _: Sequence) {
            self.starts.send((self.address, task_type)).unwrap();
        }
    }

    fn reporting(
        address: EndpointAddress,
        starts: &UnboundedSender<(EndpointAddress, TaskType)>,
    ) -> TaskStarts {
        TaskStarts {
            address,
            starts: starts.clone(),
        }
    }

    /// Add an association whose information reports its task starts on `starts`
    fn add_reporting<'a>(
        builder: &'a mut MasterBuilder<TaskStarts>,
        address: EndpointAddress,
        starts: &UnboundedSender<(EndpointAddress, TaskType)>,
    ) -> AssociationBuilder<'a, TaskStarts> {
        builder
            .add_association(
                address,
                AssociationConfig::quiet(),
                reporting(address, starts),
            )
            .unwrap()
    }

    fn class0() -> ReadRequest {
        ReadRequest::new().add_classes(Classes::class0())
    }

    /// A peer that accepts the master's connection and never answers
    async fn silent_peer() -> (TcpListener, TcpClient) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoints = EndpointList::new(listener.local_addr().unwrap().to_string());
        (listener, TcpClient::new(endpoints))
    }

    async fn next_start(
        starts: &mut UnboundedReceiver<(EndpointAddress, TaskType)>,
    ) -> (EndpointAddress, TaskType) {
        starts.recv().await.unwrap()
    }

    // catches handlers given to the wrong association, a lost poll, and a runtime add that
    // disturbs the associations added before the run
    #[tokio::test(start_paused = true)]
    async fn associations_added_before_the_run_get_their_handlers_and_polls() {
        watchdog(async {
            let (listener, client) = silent_peer().await;
            let (mut builder, channel) = MasterBuilder::<TaskStarts>::new(config());
            builder.enable();
            let (tx, mut starts) = unbounded_channel();
            let mut first = add_reporting(&mut builder, endpoint(2048), &tx);
            let first_poll = first.add_poll(class0(), Duration::from_secs(3600));
            let mut second = add_reporting(&mut builder, endpoint(1024), &tx);
            let other_poll = second.add_poll(class0(), Duration::from_secs(3600));
            let second = second.into_handle();

            tokio::spawn(builder.tcp_client(client).run());
            let _stream = listener.accept().await.unwrap();

            first_poll.demand().await.unwrap();
            assert_eq!(
                next_start(&mut starts).await,
                (endpoint(2048), TaskType::PeriodicPoll)
            );
            other_poll.demand().await.unwrap();
            assert_eq!(
                next_start(&mut starts).await,
                (endpoint(1024), TaskType::PeriodicPoll)
            );
            tokio::spawn(async move { second.read(class0()).await });
            assert_eq!(
                next_start(&mut starts).await,
                (endpoint(1024), TaskType::UserRead)
            );

            let third = channel
                .add_association(
                    endpoint(4096),
                    AssociationConfig::quiet(),
                    reporting(endpoint(4096), &tx),
                )
                .await
                .unwrap();
            tokio::spawn(async move { third.read(class0()).await });
            assert_eq!(
                next_start(&mut starts).await,
                (endpoint(4096), TaskType::UserRead)
            );
            first_poll.demand().await.unwrap();
            assert_eq!(
                next_start(&mut starts).await,
                (endpoint(2048), TaskType::PeriodicPoll)
            );
        })
        .await;
    }

    // catches associations that start in another order than they were added, such as by address
    #[tokio::test(start_paused = true)]
    async fn associations_added_before_the_run_start_in_the_order_added() {
        watchdog(async {
            let (listener, client) = silent_peer().await;
            let (mut builder, _channel) = MasterBuilder::<TaskStarts>::new(config());
            builder.enable();
            let (tx, mut starts) = unbounded_channel();
            for address in [endpoint(2048), endpoint(1024)] {
                let config =
                    AssociationConfig::quiet().startup_integrity_classes(Classes::class0());
                let _association = builder
                    .add_association(address, config, reporting(address, &tx))
                    .unwrap();
            }
            tokio::spawn(builder.tcp_client(client).run());
            let _stream = listener.accept().await.unwrap();

            assert_eq!(
                next_start(&mut starts).await,
                (endpoint(2048), TaskType::StartupIntegrity)
            );
        })
        .await;
    }

    // catches poll ids that the master numbers differently from the builder, such as all 0 or in
    // another order
    #[tokio::test(start_paused = true)]
    async fn polls_added_before_the_run_keep_the_ids_of_their_handles() {
        watchdog(async {
            let (listener, client) = silent_peer().await;
            let (mut builder, _channel) = MasterBuilder::<TaskStarts>::new(config());
            builder.enable();
            let (tx, mut starts) = unbounded_channel();
            let mut association = add_reporting(&mut builder, endpoint(1024), &tx);
            let hourly = association.add_poll(class0(), Duration::from_secs(3600));
            let frequent = association.add_poll(class0(), Duration::from_secs(10));
            tokio::spawn(builder.tcp_client(client).run());
            let _stream = listener.accept().await.unwrap();

            hourly.remove().await.unwrap();
            let demanded = tokio::time::Instant::now();
            frequent.demand().await.unwrap();
            assert_eq!(
                next_start(&mut starts).await,
                (endpoint(1024), TaskType::PeriodicPoll)
            );
            assert_eq!(demanded.elapsed(), Duration::ZERO);
            // the poll left is the frequent one, not the hourly one
            let next = tokio::time::timeout(Duration::from_secs(600), next_start(&mut starts));
            assert_eq!(
                next.await.unwrap(),
                (endpoint(1024), TaskType::PeriodicPoll)
            );
        })
        .await;
    }

    // catches a poll timer started when the poll is added, or when run is called, instead of when
    // the master starts running
    #[tokio::test(start_paused = true)]
    async fn the_timers_of_polls_added_before_the_run_start_when_it_runs() {
        watchdog(async {
            let (listener, client) = silent_peer().await;
            let (mut builder, _channel) = MasterBuilder::<TaskStarts>::new(config());
            builder.enable();
            let (tx, mut starts) = unbounded_channel();
            let mut association = add_reporting(&mut builder, endpoint(1024), &tx);
            let _poll = association.add_poll(class0(), Duration::from_secs(10));
            tokio::time::sleep(Duration::from_secs(60)).await;

            let run = builder.tcp_client(client).run();
            tokio::time::sleep(Duration::from_secs(60)).await;
            let started = tokio::time::Instant::now();
            tokio::spawn(run);
            let _stream = listener.accept().await.unwrap();

            assert_eq!(
                next_start(&mut starts).await,
                (endpoint(1024), TaskType::PeriodicPoll)
            );
            assert_eq!(started.elapsed(), Duration::from_secs(10));
        })
        .await;
    }

    // catches a run that replaces the queue the channel was created with
    #[tokio::test]
    async fn requests_made_before_the_run_are_served_once_it_runs() {
        watchdog(async {
            let level: crate::decode::DecodeLevel = crate::decode::AppDecodeLevel::Header.into();
            let (builder, channel) =
                MasterBuilder::<NullHandler>::new(config().decode_level(level));
            let answer = tokio::spawn({
                let channel = channel.clone();
                async move { channel.get_decode_level().await }
            });
            tokio::task::yield_now().await;

            let client = TcpClient::with_handler(NeverConnect::create());
            tokio::spawn(builder.tcp_client(client).run());
            assert_eq!(answer.await.unwrap(), Ok(level));
        })
        .await;
    }

    // catches a request that waits forever for a master that will never run, and a channel that
    // still accepts requests
    #[tokio::test]
    async fn dropping_a_task_that_never_ran_fails_the_requests_waiting_for_it() {
        watchdog(async {
            let (builder, channel) = MasterBuilder::<NullHandler>::new(config());
            let answer = tokio::spawn({
                let channel = channel.clone();
                async move { channel.get_decode_level().await }
            });
            tokio::task::yield_now().await;

            drop(builder.tcp_client(TcpClient::with_handler(NeverConnect::create())));
            assert_eq!(answer.await.unwrap(), Err(Shutdown));
            assert_eq!(channel.enable().await, Err(Shutdown));
        })
        .await;
    }

    /// A frame from outstation 1024 to master 1 carrying an unsolicited response with sequence
    /// `seq` and CON whose binary inputs fill the frame
    fn full_unsolicited(seq: u8) -> Vec<u8> {
        // g1v2 with 1-byte start and stop indices: binary inputs 0 to 239, each online
        let mut fragment = vec![0xF0 | seq, 0x82, 0x00, 0x00, 0x01, 0x02, 0x00, 0x00, 239];
        fragment.resize(MAX_APP_BYTES_PER_FRAME, 0x01);
        let role = LinkRole::Outstation {
            self_address: false,
        };
        let frame = fragment_frames(
            role,
            OUTSTATION,
            MASTER,
            &mut TransportSequence::default(),
            &fragment,
        );
        assert_eq!(frame.len(), MAX_LINK_FRAME_LENGTH);
        frame
    }

    // catches a master that the UDP builder doesn't tell it reads a datagram socket, whose read
    // space after an incomplete frame would be too short for a full-size datagram, which truncates
    // it: the tenth response would be lost and never confirmed. As the outstation's counterpart,
    // through the task the builder makes
    #[tokio::test]
    async fn udp_master_with_a_stream_parser_reads_full_size_datagrams_after_part_of_a_frame() {
        watchdog(async {
            let outstation = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let (mut builder, channel) = UdpMasterBuilder::<NullHandler>::new(config());
            let destination = outstation.local_addr().unwrap();
            // whose one startup request disables unsolicited responses, and which outlasts the
            // watchdog, so a stalled test can't see the request again
            let startup = AssociationConfig::quiet()
                .disable_unsol_classes(EventClasses::all())
                .response_timeout(Timeout::from_secs(60).unwrap());
            let _association = builder
                .add_association(OUTSTATION, destination, startup, null())
                .unwrap()
                .into_handle();
            builder.enable();
            let local = "127.0.0.1:0".parse().unwrap();
            let endpoint = UdpEndpoint::new(local).read_mode(LinkReadMode::Stream);
            tokio::spawn(builder.udp(endpoint).run());
            // the startup request comes from where the master is bound, and its response leaves
            // the master with nothing to send
            let mut buffer = [0; MAX_LINK_FRAME_LENGTH];
            let (count, master) = outstation.recv_from(&mut buffer).await.unwrap();
            let request = fragment_frames(
                LinkRole::Master,
                MASTER,
                OUTSTATION,
                &mut TransportSequence::default(),
                &disable_unsol_request(Sequence::default()),
            );
            assert_eq!(buffer[..count], request);
            let role = LinkRole::Outstation {
                self_address: false,
            };
            let response = fragment_frames(
                role,
                OUTSTATION,
                MASTER,
                &mut TransportSequence::default(),
                &empty_response(Sequence::default()),
            );
            outstation.send_to(&response, master).await.unwrap();

            // the master ignores the ACKs. The first datagram fills its largest read, leaving
            // part of a frame, after which a stream parser's space is a byte short of the second
            let frames: Vec<Vec<u8>> = (0..10).map(full_unsolicited).collect();
            let (ninth_start, ninth_end) = frames[8].split_at_checked(283).unwrap();
            let (tenth_start, tenth_end) = frames[9].split_at_checked(283).unwrap();
            let mut first = test_data::ACK.bytes.to_vec();
            first.extend(frames[..8].concat());
            first.extend(ninth_start);
            let datagrams = [
                first,
                [ninth_end, tenth_start].concat(),
                [tenth_end, test_data::ACK.bytes].concat(),
            ];
            assert_eq!(
                datagrams.each_ref().map(|x| x.len()),
                [2629, MAX_LINK_FRAME_LENGTH, 19]
            );
            for datagram in datagrams {
                outstation.send_to(&datagram, master).await.unwrap();
            }

            for seq in 0..10u8 {
                let (count, _) = outstation.recv_from(&mut buffer).await.unwrap();
                let (_, confirm) = test_data::user_data(&buffer[..count]).unwrap();
                assert_eq!(confirm, [0xD0 | seq, 0x00]);
            }
            drop(channel);
        })
        .await;
    }
}
