// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::time::Duration;

use tracing::Instrument;

use super::association::{AssociationCallbacks, AssociationMap};
use super::error::AssociationErrorKind;
use super::handler::UdpMasterChannel;
use super::handler::{AssociationHandle, Channel, MasterChannel, MasterChannelConfig};
use super::messages::Message;
use super::poll::{PollHandle, PollMap};
use super::request::ReadRequest;
use super::session::task::MasterTask as InnerMasterTask;
use super::{
    AssociationConfig, AssociationError, AssociationHandler, AssociationInformation, ReadHandler,
};
use crate::link::reader::LinkModes;
use crate::link::{EndpointAddress, LinkErrorMode};
use crate::phys::PhysAddr;
use crate::session::Session;
use crate::tcp::client::ClientTask;
use crate::tcp::TcpClient;
use crate::transport::FragmentAddr;
use crate::udp::factory::UdpFactory;
use crate::udp::task::UdpTask;
use crate::udp::UdpEndpoint;
use crate::util::channel::RequestReceiver;
use crate::util::clock::{MonotonicClock, TokioClock};
use crate::util::lifecycle::Enabled;

/// Builds a master on a stream-based channel (TCP, TLS or serial)
///
/// [`MasterBuilder::new`] returns the builder and the [`MasterChannel`] that controls the master.
/// Add associations and their polls, then give the builder a transport to get a [`MasterTask`].
/// Requests made through the channel before the task runs wait for it.
pub struct MasterBuilder {
    channel: MasterChannel,
    setup: Setup,
}

impl std::fmt::Debug for MasterBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasterBuilder")
            .field("config", &self.setup.config)
            .finish_non_exhaustive()
    }
}

/// Builds a master on a UDP channel
///
/// Like [`MasterBuilder`], except that each association also names the outstation's UDP address.
pub struct UdpMasterBuilder {
    channel: UdpMasterChannel,
    setup: Setup,
}

impl std::fmt::Debug for UdpMasterBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UdpMasterBuilder")
            .field("config", &self.setup.config)
            .finish_non_exhaustive()
    }
}

/// Adds polls to an association before the master runs
///
/// Returned by [`MasterBuilder::add_association`] and [`UdpMasterBuilder::add_association`]. It
/// borrows the builder; [`into_handle`](Self::into_handle) releases it.
#[must_use = "call .into_handle() if runtime access to the association is needed"]
pub struct AssociationBuilder<'a> {
    handle: AssociationHandle,
    polls: &'a mut PollMap,
    clock: TokioClock,
}

impl std::fmt::Debug for AssociationBuilder<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssociationBuilder")
            .field("address", &self.handle.address())
            .finish_non_exhaustive()
    }
}

/// A master bound to its transport, not yet running
///
/// [`run`](Self::run) supplies the associations' handlers and returns the future to spawn.
/// Dropping the task without running it shuts the master down: requests waiting for it fail with
/// [`Shutdown`](crate::app::Shutdown).
#[must_use = "a MasterTask does nothing unless you call .run()"]
pub struct MasterTask {
    setup: Setup,
    transport: Transport,
}

impl std::fmt::Debug for MasterTask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasterTask")
            .field("config", &self.setup.config)
            .finish_non_exhaustive()
    }
}

/// What a master builder gathers before it has a transport
struct Setup {
    rx: RequestReceiver<Message>,
    config: MasterChannelConfig,
    enabled: Enabled,
    clock: TokioClock,
    associations: Vec<PendingAssociation>,
}

/// An association added before the master runs, which gets its handlers at [`MasterTask::run`]
struct PendingAssociation {
    address: FragmentAddr,
    config: AssociationConfig,
    polls: PollMap,
}

enum Transport {
    Tcp(TcpClient),
    #[cfg(feature = "serial")]
    Serial(
        crate::serial::SerialPort,
        Option<tokio_serial::SerialStream>,
    ),
    Udp(UdpEndpoint),
}

impl MasterBuilder {
    /// Create a builder and the channel that controls its master
    ///
    /// The master starts disabled unless [`enable`](Self::enable) is called.
    pub fn new(config: MasterChannelConfig) -> (Self, MasterChannel) {
        let (channel, rx) = MasterChannel::create(config.request_queue_size);
        let builder = Self {
            channel: channel.clone(),
            setup: Setup::new(config, rx),
        };
        (builder, channel)
    }

    /// Start the master enabled, so it communicates as soon as it runs
    pub fn enable(&mut self) {
        self.setup.enabled = Enabled::Yes;
    }

    /// Add an association, and return a builder for its polls
    ///
    /// Its handlers are supplied when the master runs. Fails if the master already has an
    /// association with `address`.
    pub fn add_association(
        &mut self,
        address: EndpointAddress,
        config: AssociationConfig,
    ) -> Result<AssociationBuilder<'_>, AssociationError> {
        let address = FragmentAddr {
            link: address,
            phys: PhysAddr::None,
        };
        self.setup
            .add_association(self.channel.inner(), address, config)
    }

    /// A master that connects over TCP, or TLS if the client has a TLS configuration
    pub fn tcp_client(self, client: TcpClient) -> MasterTask {
        self.setup.into_task(Transport::Tcp(client))
    }

    /// A master on a serial port, opened when the task runs
    #[cfg(feature = "serial")]
    pub fn serial(self, port: crate::serial::SerialPort) -> MasterTask {
        self.setup.into_task(Transport::Serial(port, None))
    }

    /// A master on a serial port that is already open
    #[cfg(feature = "serial")]
    pub fn open_serial(self, port: crate::serial::OpenSerialPort) -> MasterTask {
        self.setup
            .into_task(Transport::Serial(port.port, Some(port.stream)))
    }
}

impl UdpMasterBuilder {
    /// Create a builder and the channel that controls its master
    ///
    /// The master starts disabled unless [`enable`](Self::enable) is called.
    pub fn new(config: MasterChannelConfig) -> (Self, UdpMasterChannel) {
        let (channel, rx) = UdpMasterChannel::create(config.request_queue_size);
        let builder = Self {
            channel: channel.clone(),
            setup: Setup::new(config, rx),
        };
        (builder, channel)
    }

    /// Start the master enabled, so it communicates as soon as it runs
    pub fn enable(&mut self) {
        self.setup.enabled = Enabled::Yes;
    }

    /// Add an association with the outstation at `destination`, and return a builder for its polls
    ///
    /// Its handlers are supplied when the master runs. Fails if the master already has an
    /// association with `address`.
    pub fn add_association(
        &mut self,
        address: EndpointAddress,
        destination: SocketAddr,
        config: AssociationConfig,
    ) -> Result<AssociationBuilder<'_>, AssociationError> {
        let address = FragmentAddr {
            link: address,
            phys: PhysAddr::Udp(destination),
        };
        self.setup
            .add_association(self.channel.inner(), address, config)
    }

    /// A master on a UDP socket
    pub fn udp(self, endpoint: UdpEndpoint) -> MasterTask {
        self.setup.into_task(Transport::Udp(endpoint))
    }
}

impl AssociationBuilder<'_> {
    /// Add a periodic poll, whose timer starts when the master runs. A `period` under 1 ms is
    /// treated as 1 ms.
    ///
    /// Requests made through the returned handle wait for the master to run.
    pub fn add_poll(&mut self, request: ReadRequest, period: Duration) -> PollHandle {
        let id = self.polls.add(request, period, self.clock.now());
        PollHandle::new(self.handle.clone(), id)
    }

    /// The handle to the association, releasing the builder's borrow
    pub fn into_handle(self) -> AssociationHandle {
        self.handle
    }
}

impl MasterTask {
    /// Install the associations' handlers, and return the future that runs the master
    ///
    /// `factory` is called once for each association added to the builder, in the order they were
    /// added, with its address, and returns its read handler, association handler and association
    /// information. It is dropped before this returns. Associations added later through the
    /// channel take their handlers directly.
    ///
    /// The master's timers, such as those of its polls, start when the future is first polled. It
    /// completes when the master is shut down with [`MasterChannel::shutdown`], or when the channel
    /// and every handle made from it have been dropped.
    pub fn run<F>(self, mut factory: F) -> impl Future<Output = ()> + Send + 'static
    where
        F: FnMut(
            EndpointAddress,
        ) -> (
            Box<dyn ReadHandler>,
            Box<dyn AssociationHandler>,
            Box<dyn AssociationInformation>,
        ),
    {
        let link_modes = self.transport.link_modes();
        let task = self.setup.into_inner(link_modes, &mut factory);
        self.transport.run_master(task)
    }
}

impl Setup {
    fn new(config: MasterChannelConfig, rx: RequestReceiver<Message>) -> Self {
        Self {
            rx,
            config,
            enabled: Enabled::No,
            clock: TokioClock::new(),
            associations: Vec::new(),
        }
    }

    fn add_association(
        &mut self,
        channel: &Channel,
        address: FragmentAddr,
        config: AssociationConfig,
    ) -> Result<AssociationBuilder<'_>, AssociationError> {
        if self
            .associations
            .iter()
            .any(|x| x.address.link == address.link)
        {
            return Err(AssociationErrorKind::DuplicateAddress(address.link).into());
        }
        let pending = self.associations.push_mut(PendingAssociation {
            address,
            config,
            polls: PollMap::new_deferred(),
        });
        Ok(AssociationBuilder {
            handle: AssociationHandle::new(address.link, channel.clone()),
            polls: &mut pending.polls,
            clock: self.clock,
        })
    }

    fn into_task(self, transport: Transport) -> MasterTask {
        MasterTask {
            setup: self,
            transport,
        }
    }

    /// The master task, with each pending association given the handlers `factory` makes
    fn into_inner<F>(self, link_modes: LinkModes, factory: &mut F) -> InnerMasterTask
    where
        F: FnMut(
            EndpointAddress,
        ) -> (
            Box<dyn ReadHandler>,
            Box<dyn AssociationHandler>,
            Box<dyn AssociationInformation>,
        ),
    {
        let mut associations = AssociationMap::with_clock(self.clock);
        for pending in self.associations {
            let (read, handler, information) = factory(pending.address.link);
            let callbacks = AssociationCallbacks::new(read, handler, information);
            // the builder refused duplicate addresses, so this can't fail
            if let Err(err) = associations.register_deferred(
                pending.address,
                pending.config,
                callbacks,
                pending.polls,
            ) {
                tracing::error!("association not added: {err}");
            }
        }
        InnerMasterTask::with_associations(
            self.enabled,
            associations,
            link_modes,
            self.config,
            self.rx,
        )
    }
}

impl Transport {
    fn link_modes(&self) -> LinkModes {
        match self {
            Self::Tcp(client) => LinkModes::stream(client.link_error_mode),
            #[cfg(feature = "serial")]
            Self::Serial(..) => LinkModes::serial(),
            Self::Udp(endpoint) => LinkModes {
                error_mode: LinkErrorMode::Discard,
                read_mode: endpoint.read_mode,
            },
        }
    }

    /// The future that runs `task`, boxed so that the crate that polls it, which may not be this
    /// one, reaches the session through a vtable instead of compiling it again
    fn run_master(self, mut task: InnerMasterTask) -> impl Future<Output = ()> + Send + 'static {
        let future: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(async move {
            task.start();
            self.run(Session::master(task)).await;
        });
        future
    }

    async fn run(self, session: Session) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{FunctionCode, Listener, MaybeAsync, Sequence, Shutdown};
    use crate::master::messages::{AssociationMsgType, Message};
    use crate::master::poll::PollMsg;
    use crate::master::test_fixtures::null;
    use crate::master::{Classes, TaskType};
    use crate::tcp::{ClientConnectionHandler, ClientState, EndpointList};
    use crate::util::test_support::watchdog;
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
        builder: &mut MasterBuilder,
        address: EndpointAddress,
    ) -> Result<AssociationBuilder<'_>, AssociationError> {
        builder.add_association(address, AssociationConfig::quiet())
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
            Message::Association(msg) => {
                assert_eq!(msg.address, address);
                assert!(matches!(
                    msg.details,
                    AssociationMsgType::Poll(PollMsg::Demand(0))
                ));
            }
            _ => panic!("expected an association message"),
        }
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
        let (mut builder, channel) = MasterBuilder::new(config());
        builder.enable();
        let (listener, mut states) = channel_listener();
        let task =
            builder.tcp_client(TcpClient::with_handler(NeverConnect::create()).listener(listener));

        let join = tokio::spawn(task.run(|_| panic!("no associations")));
        assert_eq!(states.recv().await, Some(ClientState::Connecting));

        drop(channel);
        join.await.unwrap();
    }

    #[tokio::test]
    async fn disabled_tcp_task_reports_disabled() {
        let (builder, channel) = MasterBuilder::new(config());
        let (listener, mut states) = channel_listener();
        let task =
            builder.tcp_client(TcpClient::with_handler(NeverConnect::create()).listener(listener));

        let join = tokio::spawn(task.run(|_| panic!("no associations")));
        assert_eq!(states.recv().await, Some(ClientState::Disabled));

        drop(channel);
        join.await.unwrap();
    }

    #[cfg(feature = "serial")]
    #[tokio::test]
    async fn enabled_serial_task_does_not_report_disabled() {
        let (mut builder, channel) = MasterBuilder::new(config());
        builder.enable();
        let (listener, mut states) = channel_listener();
        let port = crate::serial::SerialPort::new(
            "/path/that/does/not/exist/dnp3-test",
            crate::serial::SerialSettings::default(),
        )
        .retry(crate::app::RetryStrategy::new(
            Duration::from_secs(60),
            Duration::from_secs(60),
        ))
        .listener(listener);
        let task = builder.serial(port);

        let join = tokio::spawn(task.run(|_| panic!("no associations")));
        assert!(matches!(
            states.recv().await,
            Some(crate::serial::PortState::Wait(_))
        ));

        drop(channel);
        join.await.unwrap();
    }

    #[cfg(feature = "serial")]
    #[tokio::test]
    async fn disabled_serial_task_reports_disabled() {
        let (builder, channel) = MasterBuilder::new(config());
        let (listener, mut states) = channel_listener();
        let port = crate::serial::SerialPort::new(
            "/path/that/does/not/exist/dnp3-test",
            crate::serial::SerialSettings::default(),
        )
        .retry(crate::app::RetryStrategy::new(
            Duration::from_secs(60),
            Duration::from_secs(60),
        ))
        .listener(listener);
        let task = builder.serial(port);

        let join = tokio::spawn(task.run(|_| panic!("no associations")));
        assert_eq!(
            states.recv().await,
            Some(crate::serial::PortState::Disabled)
        );

        drop(channel);
        join.await.unwrap();
    }

    /// Reports the start of each task as the address of the association it's for
    struct TaskStarts {
        address: EndpointAddress,
        starts: UnboundedSender<(EndpointAddress, TaskType)>,
    }

    impl AssociationInformation for TaskStarts {
        fn task_start(&mut self, task_type: TaskType, _: FunctionCode, _: Sequence) {
            self.starts.send((self.address, task_type)).unwrap();
        }
    }

    type Handlers = (
        Box<dyn ReadHandler>,
        Box<dyn AssociationHandler>,
        Box<dyn AssociationInformation>,
    );

    fn reporting(
        address: EndpointAddress,
        starts: &UnboundedSender<(EndpointAddress, TaskType)>,
    ) -> Handlers {
        let information = TaskStarts {
            address,
            starts: starts.clone(),
        };
        (null(), null(), Box::new(information))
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

    // catches swapped handlers, a lost poll id, a factory called lazily or out of order, and a
    // runtime add that disturbs the associations added before the run
    #[tokio::test(start_paused = true)]
    async fn associations_added_before_the_run_get_their_handlers_and_polls() {
        watchdog(async {
            let (listener, client) = silent_peer().await;
            let (mut builder, channel) = MasterBuilder::new(config());
            builder.enable();
            let mut first = builder
                .add_association(endpoint(1024), AssociationConfig::quiet())
                .unwrap();
            let poll = first.add_poll(class0(), Duration::from_secs(3600));
            let _first = first.into_handle();
            let second = builder
                .add_association(endpoint(2048), AssociationConfig::quiet())
                .unwrap()
                .into_handle();

            let (tx, mut starts) = unbounded_channel();
            let mut called = Vec::new();
            let run = builder.tcp_client(client).run(|address| {
                called.push(address);
                reporting(address, &tx)
            });
            assert_eq!(called, [endpoint(1024), endpoint(2048)]);
            tokio::spawn(run);
            let _stream = listener.accept().await.unwrap();

            poll.demand().await.unwrap();
            assert_eq!(
                next_start(&mut starts).await,
                (endpoint(1024), TaskType::PeriodicPoll)
            );
            tokio::spawn(async move { second.read(class0()).await });
            assert_eq!(
                next_start(&mut starts).await,
                (endpoint(2048), TaskType::UserRead)
            );

            let (read, handler, information) = reporting(endpoint(4096), &tx);
            let third = channel
                .add_association(
                    endpoint(4096),
                    AssociationConfig::quiet(),
                    read,
                    handler,
                    information,
                )
                .await
                .unwrap();
            tokio::spawn(async move { third.read(class0()).await });
            assert_eq!(
                next_start(&mut starts).await,
                (endpoint(4096), TaskType::UserRead)
            );
        })
        .await;
    }

    // catches a poll timer started when the poll is added instead of when the master runs
    #[tokio::test(start_paused = true)]
    async fn the_timers_of_polls_added_before_the_run_start_when_it_runs() {
        watchdog(async {
            let (listener, client) = silent_peer().await;
            let (mut builder, _channel) = MasterBuilder::new(config());
            builder.enable();
            let mut association = builder
                .add_association(endpoint(1024), AssociationConfig::quiet())
                .unwrap();
            let _poll = association.add_poll(class0(), Duration::from_secs(10));
            tokio::time::sleep(Duration::from_secs(60)).await;

            let (tx, mut starts) = unbounded_channel();
            let run = builder
                .tcp_client(client)
                .run(|address| reporting(address, &tx));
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
            let (builder, channel) = MasterBuilder::new(config().decode_level(level));
            let answer = tokio::spawn({
                let channel = channel.clone();
                async move { channel.get_decode_level().await }
            });
            tokio::task::yield_now().await;

            let client = TcpClient::with_handler(NeverConnect::create());
            tokio::spawn(
                builder
                    .tcp_client(client)
                    .run(|_| panic!("no associations")),
            );
            assert_eq!(answer.await.unwrap(), Ok(level));
        })
        .await;
    }

    // catches a request that waits forever for a master that will never run, and a channel that
    // still accepts requests
    #[tokio::test]
    async fn dropping_a_task_that_never_ran_fails_the_requests_waiting_for_it() {
        watchdog(async {
            let (builder, channel) = MasterBuilder::new(config());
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
}
