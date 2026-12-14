// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::net::SocketAddr;
use std::num::NonZeroUsize;

use tokio::task::JoinError;
use tracing::Instrument;

use crate::app::{Listener, Shutdown};
use crate::link::LinkErrorMode;
use crate::outstation::builder::PhysLayerKind;
use crate::outstation::{
    ConnectionState, OutstationApplication, OutstationBuilder, OutstationChannel, OutstationTask,
};
use crate::phys::Socket;
use crate::tcp::accept::{Acceptor, Listen};
use crate::tcp::no_delay::configure_no_delay;
use crate::tcp::server_task::{NewSession, ServerRoute};
use crate::tcp::session_slot::SessionOffer;
use crate::tcp::task_pool::TaskPool;
use crate::tcp::{AddressFilter, FilterError, ServerHandle, TcpServer};
use crate::util::lifecycle::StopReason;
use crate::util::run_state::RunObserver;
use crate::util::shutdown::ShutdownListener;

/// How many TLS handshakes a server runs at once, unless [`Server::max_handshakes`] says otherwise
const DEFAULT_MAX_HANDSHAKES: NonZeroUsize = NonZeroUsize::new(16).unwrap();

/// The setting that limits the handshakes, for the log
const MAX_HANDSHAKES_SETTING: &str = "max_handshakes";

struct OutstationInfo {
    filter: AddressFilter,
    channel: OutstationChannel,
    /// sees the outstation shut down
    run: RunObserver,
    /// hands the outstation's adapter each connection for it
    sender: SessionOffer,
    /// the id of the newest connection handed over, if any
    newest: Option<u64>,
}

impl OutstationInfo {
    /// False once the outstation was shut down, or its adapter is gone
    fn is_available(&self) -> bool {
        self.run.stop() != Some(StopReason::Shutdown) && !self.sender.is_closed()
    }

    /// Hand `session` to the outstation's adapter, unless a newer connection was handed over
    /// already: handshakes finish out of order, and the newest connection accepted wins. The
    /// handoff never waits, so an outstation that isn't taking connections, such as one whose
    /// task isn't running, can't hold up the accept loop and every other outstation.
    fn hand_off(&mut self, session: NewSession) {
        let (id, addr) = (session.id, session.remote);
        if self.newest.is_some_and(|newest| newest > id) {
            tracing::info!("closing connection {id} from {addr}: a newer one was handed over");
            return;
        }
        match self.sender.offer(session) {
            Ok(()) => self.newest = Some(id),
            Err(Shutdown { .. }) => {
                tracing::warn!("outstation is shut down, closing connection from {addr}")
            }
        }
    }
}

/// A TCP server that routes each connection to one of its outstations by the peer's address
///
/// Add outstation channels with [`Server::add_channel`], then [`Server::bind`] it and run the
/// [`ServerTask`] it returns. Each channel runs its own [`OutstationTask`].
pub struct Server {
    tcp: TcpServer,
    link_error_mode: LinkErrorMode,
    router: Router,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("tcp", &self.tcp)
            .finish_non_exhaustive()
    }
}

/// A connection whose TLS handshake succeeded, or nothing if the handshake failed or the route it
/// matched went away first
type Handshake = Option<NewSession>;

/// What the accept loop needs to route connections
struct Router {
    connection_id: u64,
    no_delay: bool,
    outstations: Vec<OutstationInfo>,
    connection_handler: ServerConnectionHandler,
    /// the TLS handshakes running, which dropping the router aborts
    handshakes: TaskPool<Handshake>,
}

struct AcceptTask<L = tokio::net::TcpListener> {
    router: Router,
    listener: L,
    shutdown_rx: ShutdownListener,
}

/// A bound [`Server`], not yet accepting connections
#[must_use = "a ServerTask does nothing unless you call .run()"]
pub struct ServerTask {
    inner: AcceptTask,
    span: tracing::Span,
}

impl std::fmt::Debug for ServerTask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerTask").finish_non_exhaustive()
    }
}

enum ServerConnectionHandler {
    Tcp,
    #[cfg(feature = "enable-tls")]
    Tls(crate::tcp::tls::TlsServerConfig),
}

/// What the accept loop waits for
enum Event<S> {
    Accepted(S, SocketAddr),
    Handshake(Result<Handshake, JoinError>),
}

impl Server {
    /// A server accepting on `server`, whose outstations handle malformed link frames as
    /// `link_error_mode` says
    pub fn new(server: TcpServer, link_error_mode: LinkErrorMode) -> Self {
        let no_delay = server.no_delay;
        Self {
            tcp: server,
            link_error_mode,
            router: Router {
                connection_id: 0,
                no_delay,
                outstations: Vec::new(),
                connection_handler: ServerConnectionHandler::Tcp,
                handshakes: TaskPool::new(DEFAULT_MAX_HANDSHAKES, MAX_HANDSHAKES_SETTING),
            },
        }
    }

    /// Accept TLS connections instead of plain TCP
    ///
    /// The server runs the handshake of each connection a channel's filter matches in a task of
    /// its own, so a peer that stalls its handshake doesn't hold up the others. It closes a
    /// handshake that takes longer than 5 seconds, and runs at most
    /// [`max_handshakes`](Self::max_handshakes) at once.
    #[cfg(feature = "enable-tls")]
    pub fn tls(&mut self, config: crate::tcp::tls::TlsServerConfig) {
        self.router.connection_handler = ServerConnectionHandler::Tls(config);
    }

    /// Set how many TLS handshakes the server runs at once (default: 16)
    ///
    /// When the limit is reached, the server keeps accepting connections, and closes each new
    /// one that needs a handshake until a handshake finishes; the master retries. Connections
    /// that no channel's filter matches are closed as usual. The limit applies to this server
    /// alone, across its channels, so peers that stall their handshakes can still refuse
    /// legitimate masters while they hold every place: on an untrusted network, give each
    /// channel a restrictive [`AddressFilter`].
    #[cfg(feature = "enable-tls")]
    pub fn max_handshakes(&mut self, max: NonZeroUsize) {
        self.router.handshakes = TaskPool::new(max, MAX_HANDSHAKES_SETTING);
    }

    /// Add an outstation channel, of one or more outstations, that serves the connections `filter`
    /// matches, and return the task that runs it
    ///
    /// Fails if `filter` overlaps the filter of a channel already added, consuming `builder`. The
    /// server routes each connection by its filter alone, so the addresses of the outstations
    /// need only be unique on their own channel. The channel starts disabled, and closes the
    /// connections it's handed until [`OutstationChannel::enable`] is called; `listener` hears
    /// when it gains and loses a connection.
    ///
    /// The server closes a connection that no filter matches before any other work, such as a
    /// TLS handshake. On an untrusted network, prefer a filter naming the masters' addresses to
    /// [`AddressFilter::Any`].
    pub fn add_channel<A: OutstationApplication>(
        &mut self,
        builder: OutstationBuilder<A>,
        filter: AddressFilter,
        listener: Box<dyn Listener<ConnectionState>>,
    ) -> Result<OutstationTask<A>, FilterError> {
        self.check_filter(&filter)?;
        let (route, sender) =
            ServerRoute::create(listener, self.link_error_mode, self.tcp.address());
        let channel = builder.channel().clone();
        let run = channel.observer();
        let task = builder.into_task(PhysLayerKind::Server(route));
        self.router.outstations.push(OutstationInfo {
            filter,
            channel,
            run,
            sender,
            newest: None,
        });
        Ok(task)
    }

    /// Fails if `filter` overlaps the filter of a channel already added
    pub(crate) fn check_filter(&mut self, filter: &AddressFilter) -> Result<(), FilterError> {
        // a channel shut down, or whose task was dropped, no longer holds its filter
        self.router.outstations.retain(OutstationInfo::is_available);
        if self
            .router
            .outstations
            .iter()
            .any(|x| filter.conflicts_with(&x.filter))
        {
            return Err(FilterError);
        }
        Ok(())
    }

    /// Bind the server, returning its handle and the task that accepts connections
    ///
    /// Shutting the handle down, or dropping it, stops the server and shuts down its outstations.
    /// The accept loop shuts them down when it sees the request, so until then they still accept
    /// calls.
    pub async fn bind(self) -> std::io::Result<(ServerHandle, ServerTask)> {
        let listener = self.tcp.bind().await?;
        let addr = listener.local_addr().ok();
        Ok(self.router.into_task(listener, addr))
    }
}

impl ServerTask {
    /// The future that accepts connections and routes them to the outstations, until the server's
    /// handle shuts it down or is dropped
    pub fn run(self) -> impl Future<Output = Shutdown> + Send {
        self.inner.run().instrument(self.span)
    }
}

impl Router {
    fn into_task(
        self,
        listener: tokio::net::TcpListener,
        addr: Option<SocketAddr>,
    ) -> (ServerHandle, ServerTask) {
        let span = match addr {
            Some(addr) => tracing::info_span!("tcp-server", "listen" = ?addr),
            None => tracing::info_span!("tcp-server"),
        };
        let (handle, inner) = self.accept_task(listener, addr);
        (handle, ServerTask { inner, span })
    }

    fn accept_task<L: Listen>(
        self,
        listener: L,
        addr: Option<SocketAddr>,
    ) -> (ServerHandle, AcceptTask<L>) {
        let (signal, shutdown_rx) = crate::util::shutdown::shutdown_signal();
        let task = AcceptTask {
            router: self,
            listener,
            shutdown_rx,
        };
        (ServerHandle { addr, signal }, task)
    }

    async fn run<L: Listen>(&mut self, listener: L, mut shutdown_rx: ShutdownListener) -> Shutdown {
        tracing::info!("accepting connections");

        let mut acceptor = Acceptor::new(listener);
        while let Ok(event) = self.next_event(&mut acceptor, &mut shutdown_rx).await {
            match event {
                Event::Accepted(stream, addr) => self.process_connection(stream, addr),
                Event::Handshake(result) => self.complete_handshake(result),
            }
        }

        tracing::info!("shutting down outstations");

        for x in self.outstations.iter() {
            x.channel.shutdown();
        }

        tracing::info!("shutdown");

        Shutdown::default()
    }

    /// The next connection, with the server's no-delay setting applied, or the next handshake
    /// to finish
    async fn next_event<L: Listen>(
        &mut self,
        acceptor: &mut Acceptor<L>,
        shutdown: &mut ShutdownListener,
    ) -> Result<Event<L::Stream>, Shutdown> {
        // biased, so a shutdown wins over everything that is ready, and a finished handshake,
        // which frees its place, over a connection
        tokio::select! {
            biased;
            _ = shutdown.wait() => Err(Shutdown::default()),
            result = self.handshakes.join_next() => Ok(Event::Handshake(result)),
            (stream, addr) = acceptor.accept() => {
                configure_no_delay(self.no_delay, &stream);
                Ok(Event::Accepted(stream, addr))
            }
        }
    }

    /// Route a connection: hand it to the outstation whose filter matches it, or start its TLS
    /// handshake, which [`Self::complete_handshake`] hands over
    fn process_connection<S: Socket>(&mut self, stream: S, addr: SocketAddr) {
        let id = self.connection_id;
        self.connection_id = self.connection_id.wrapping_add(1);

        tracing::info!("accepted connection {} from: {}", id, addr);

        let Some(route) = route(&mut self.outstations, addr) else {
            tracing::warn!("no matching outstation for: {}", addr);
            return;
        };

        match &self.connection_handler {
            ServerConnectionHandler::Tcp => {
                route.hand_off(NewSession::new(id, addr, stream.into_phys()))
            }
            #[cfg(feature = "enable-tls")]
            ServerConnectionHandler::Tls(config) => {
                let handshake = handshake(config, route, stream, id, addr);
                // a handshake that finished since the loop last looked made room
                if let Some(finished) = self.handshakes.try_spawn(addr, handshake) {
                    self.complete_handshake(finished);
                }
            }
        }
    }

    /// Hand a connection whose handshake succeeded to the outstation it matched, if it's still
    /// there
    fn complete_handshake(&mut self, result: Result<Handshake, JoinError>) {
        // a failed handshake was logged, and a panic was reported by the task
        let Ok(Some(session)) = result else {
            return;
        };
        // routes are only added before the server runs, and their filters don't overlap, so
        // this is the route the connection matched when it was accepted, if it's still there
        match route(&mut self.outstations, session.remote) {
            Some(route) => route.hand_off(session),
            None => tracing::warn!(
                "outstation is shut down, closing connection from {}",
                session.remote
            ),
        }
    }
}

/// The outstation whose filter matches `addr`, among those still available
fn route(outstations: &mut Vec<OutstationInfo>, addr: SocketAddr) -> Option<&mut OutstationInfo> {
    // a stopped outstation, or one whose adapter is gone, no longer matches connections
    outstations.retain(OutstationInfo::is_available);
    outstations.iter_mut().find(|x| x.filter.matches(addr.ip()))
}

/// The TLS handshake of connection `id` from `addr`, which `route` matched, as a future that
/// owns what it needs. It gives up as soon as the route goes away, which frees its place in the
/// pool: once the outstation is shut down, or its adapter is gone, it would only be closed.
#[cfg(feature = "enable-tls")]
fn handshake<S: Socket>(
    config: &crate::tcp::tls::TlsServerConfig,
    route: &OutstationInfo,
    stream: S,
    id: u64,
    addr: SocketAddr,
) -> impl Future<Output = Handshake> + Send + 'static {
    let handshake = config.handle_connection(stream);
    // a disabled outstation still takes its connections, to close them, so only a shutdown counts
    let mut outstation = route.run.clone();
    let adapter_gone = route.sender.closed();
    async move {
        let result = tokio::select! {
            biased;
            () = outstation.shut_down() => None,
            () = adapter_gone => None,
            result = handshake => Some(result),
        };
        let Some(result) = result else {
            tracing::warn!("outstation is shut down, closing connection from {addr}");
            return None;
        };
        let phys = result.inspect_err(|err| err.log(addr)).ok()?;
        Some(NewSession::new(id, addr, phys))
    }
}

impl<L: Listen> AcceptTask<L> {
    // an `async fn` would hold `self` twice: 152 more bytes
    fn run(mut self) -> impl Future<Output = Shutdown> {
        async move { self.router.run(self.listener, self.shutdown_rx).await }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{MaybeAsync, NullListener};
    use crate::outstation::{
        OutstationApplication, OutstationChannel, OutstationConfig, OutstationHandle,
        OutstationTask,
    };
    use crate::tcp::accept::test_util::{
        expect_attempt_gaps, Fault, FaultyListener, Peers, LOOPBACK, RESET, UNKNOWN,
    };
    use crate::tcp::accept::ACCEPT_ERROR_DELAY;
    use crate::util::test_support::{
        self, outstation_builder, single_outstation, watchdog, NullApplication, MASTER_REQUEST,
        OUTSTATION_REPLY,
    };
    use std::time::Duration;
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
    use tokio::sync::mpsc;

    fn outstation_config() -> OutstationConfig {
        test_support::outstation_config(10, 1)
    }

    /// outstation 1024, which sends nothing until it is asked
    fn quiet_outstation_1024() -> OutstationConfig {
        test_support::outstation_config(1024, 1).support_unsolicited(false)
    }

    /// the outstation 1024 answers a link status request on `peer`
    async fn answers<S: AsyncRead + AsyncWrite + Unpin>(peer: &mut S) {
        peer.write_all(&MASTER_REQUEST).await.unwrap();
        peer.flush().await.unwrap();
        let mut reply = [0; 10];
        peer.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, OUTSTATION_REPLY);
    }

    /// Add a channel of the outstation `config` describes to `server`, enabled, returning the
    /// channel and the future that runs it with `application`
    fn add_outstation_no_spawn<A: OutstationApplication>(
        server: &mut Server,
        config: OutstationConfig,
        application: A,
        listener: Box<dyn Listener<ConnectionState>>,
        filter: AddressFilter,
    ) -> Result<(OutstationChannel, impl Future<Output = ()>), FilterError> {
        let (builder, channel, _) = single_outstation(config, application);
        let task = server.add_channel(builder, filter, listener)?;
        channel.enable();
        Ok((channel, task.run()))
    }

    struct ConnectionListener(mpsc::UnboundedSender<ConnectionState>);
    impl Listener<ConnectionState> for ConnectionListener {
        fn update(&mut self, value: ConnectionState) -> MaybeAsync<()> {
            self.0.send(value).unwrap();
            MaybeAsync::ready(())
        }
    }

    /// a server with one outstation that reports its connection state
    fn server_with_outstation() -> (Server, mpsc::UnboundedReceiver<ConnectionState>) {
        server_with_filter(AddressFilter::Any)
    }

    fn server_with_filter(
        filter: AddressFilter,
    ) -> (Server, mpsc::UnboundedReceiver<ConnectionState>) {
        let mut server = Server::new(
            TcpServer::new("127.0.0.1:0".parse().unwrap()),
            LinkErrorMode::Close,
        );
        let rx = add_outstation(&mut server, filter).unwrap();
        (server, rx)
    }

    /// add an outstation that reports its connection state, and spawn it
    fn add_outstation(
        server: &mut Server,
        filter: AddressFilter,
    ) -> Result<mpsc::UnboundedReceiver<ConnectionState>, FilterError> {
        let (tx, rx) = mpsc::unbounded_channel();
        let (_handle, future) = add_outstation_no_spawn(
            server,
            outstation_config(),
            NullApplication,
            Box::new(ConnectionListener(tx)),
            filter,
        )?;
        tokio::spawn(future);
        Ok(rx)
    }

    #[cfg(feature = "enable-tls")]
    mod tls {
        use super::*;
        use crate::tcp::tls::MinTlsVersion;
        use crate::util::test_support::tls::{rustls_client, server_config};
        use crate::util::test_support::{Timeline, NULL_UNSOLICITED_HEADER};
        use std::num::NonZeroUsize;
        use std::sync::Arc;
        use tokio::net::{TcpListener, TcpStream};
        use tokio_rustls::rustls::pki_types::{IpAddr, ServerName};

        const fn secs(x: u64) -> Duration {
            Duration::from_secs(x)
        }

        /// a TLS server, without outstations yet
        fn empty_tls_server() -> Server {
            let mut server = Server::new(
                TcpServer::new("127.0.0.1:0".parse().unwrap()),
                LinkErrorMode::Close,
            );
            server.tls(server_config(MinTlsVersion::V12));
            server
        }

        /// a TLS server with one outstation, registered with `filter`, that reports its connection
        /// state
        fn tls_server(
            config: OutstationConfig,
            filter: AddressFilter,
        ) -> (Server, Timeline<ConnectionState>) {
            let mut server = empty_tls_server();
            let (listener, timeline) = Timeline::new();
            let (_handle, future) =
                add_outstation_no_spawn(&mut server, config, NullApplication, listener, filter)
                    .unwrap();
            tokio::spawn(future);
            (server, timeline)
        }

        /// run the server on a loopback listener, returning the handle that keeps it running, the
        /// address to connect to and the server's task
        async fn run_on_loopback(
            server: Server,
        ) -> (ServerHandle, SocketAddr, tokio::task::JoinHandle<Shutdown>) {
            let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = socket.local_addr().unwrap();
            let (handle, task) = server.router.accept_task(socket, None);
            (handle, addr, tokio::spawn(task.run()))
        }

        /// a TLS server on an OS-assigned port with one outstation that reports its connection state
        async fn spawn_tls_server() -> (ServerHandle, SocketAddr, Timeline<ConnectionState>) {
            let (handle, addr, timeline, _task) = spawn_tls_server_with(AddressFilter::Any).await;
            (handle, addr, timeline)
        }

        /// a TLS server on an OS-assigned port with one outstation, registered with `filter`, that
        /// reports its connection state, and the server's task
        async fn spawn_tls_server_with(
            filter: AddressFilter,
        ) -> (
            ServerHandle,
            SocketAddr,
            Timeline<ConnectionState>,
            tokio::task::JoinHandle<Shutdown>,
        ) {
            let (server, timeline) = tls_server(outstation_config(), filter);
            let (handle, addr, task) = run_on_loopback(server).await;
            (handle, addr, timeline, task)
        }

        fn server_name() -> ServerName<'static> {
            ServerName::IpAddress(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED.into()))
        }

        /// complete a TLS handshake with the server as a master holding the expected certificate
        async fn connect_tls(addr: SocketAddr) -> tokio_rustls::client::TlsStream<TcpStream> {
            handshake(TcpStream::connect(addr).await.unwrap()).await
        }

        /// complete a TLS handshake over `socket` as a master holding the expected certificate
        async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(
            socket: S,
        ) -> tokio_rustls::client::TlsStream<S> {
            tokio_rustls::TlsConnector::from(Arc::new(rustls_client(MinTlsVersion::V12.into())))
                .connect(server_name(), socket)
                .await
                .unwrap()
        }

        /// the first flight of a master's TLS handshake
        fn client_hello() -> Vec<u8> {
            let mut connection = tokio_rustls::rustls::ClientConnection::new(
                Arc::new(rustls_client(MinTlsVersion::V12.into())),
                server_name(),
            )
            .unwrap();
            let mut hello = Vec::new();
            connection.write_tls(&mut hello).unwrap();
            hello
        }

        /// the content type of a TLS record that carries handshake messages
        const HANDSHAKE_RECORD: u8 = 0x16;

        /// whether an error means the server closed the connection
        fn is_closed(err: &std::io::Error) -> bool {
            matches!(
                err.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::BrokenPipe
            )
        }

        /// wait for the server to close a connection, discarding anything it sends first
        async fn assert_closed<S: AsyncRead + Unpin>(socket: &mut S) {
            let mut buffer = [0; 64];
            while let Ok(1..) = socket.read(&mut buffer).await {}
        }

        /// How a test makes an outstation go away
        #[derive(Copy, Clone, Debug)]
        enum GoAway {
            Shutdown,
            DropAdapter,
        }

        // catches a handshake that isn't raced against its outstation going away: it would hold
        // the only place until the handshake timeout, and the sibling would be closed
        #[tokio::test(start_paused = true)]
        async fn an_outstation_going_away_during_its_withheld_handshake_lets_a_sibling_be_served() {
            for go_away in [GoAway::Shutdown, GoAway::DropAdapter] {
                watchdog(async move {
                    let sibling_ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1));
                    let mut server = empty_tls_server();
                    // so the sibling is served only if the withheld handshake frees its place
                    server.max_handshakes(NonZeroUsize::MIN);
                    let (gone, future) = add_outstation_no_spawn(
                        &mut server,
                        outstation_config(),
                        NullApplication,
                        crate::app::NullListener::create(),
                        AddressFilter::Exact(LOOPBACK),
                    )
                    .unwrap();
                    // never polled, so only the stop signal or the dropped future can retire it
                    let mut gone_adapter = Some(Box::pin(future));
                    let (listener, mut sibling) = Timeline::new();
                    let (_sibling, future) = add_outstation_no_spawn(
                        &mut server,
                        outstation_config(),
                        NullApplication,
                        listener,
                        AddressFilter::Exact(sibling_ip),
                    )
                    .unwrap();
                    tokio::spawn(future);
                    let (accept, mut peers) = FaultyListener::new(&[]);
                    let (_handle, task) = server.router.accept_task(accept, None);
                    tokio::spawn(task.run());

                    // never sends its ClientHello
                    let (_withheld, _) = peers.connect(LOOPBACK);
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    match go_away {
                        GoAway::Shutdown => gone.shutdown(),
                        GoAway::DropAdapter => drop(gone_adapter.take()),
                    }

                    let (peer, _) = peers.connect(sibling_ip);
                    let _tls = handshake(peer).await;
                    sibling
                        .expect(Duration::from_millis(1), ConnectionState::Connected)
                        .await;
                    drop(gone_adapter);
                })
                .await;
            }
        }

        // catches a handshake whose place isn't freed when it times out: with one place, the next
        // peer would be closed
        #[tokio::test(start_paused = true)]
        async fn tls_server_closes_a_stalled_handshake_after_the_timeout_and_accepts_the_next() {
            watchdog(async {
                let (mut server, mut timeline) =
                    tls_server(outstation_config(), AddressFilter::Any);
                server.max_handshakes(NonZeroUsize::MIN);
                let (_handle, mut peers) = run_in_memory(server);
                // a peer that connects and never sends its ClientHello
                let (mut stalled, stalled_addr) = peers.connect(LOOPBACK);
                assert_closed(&mut stalled).await;
                assert_eq!(timeline.now(), secs(5));
                timeline.assert_quiet();
                // the timeout ran from the accept
                assert_eq!(peers.accepts(stalled_addr).await.elapsed(), secs(5));

                let (socket, _) = peers.connect(LOOPBACK);
                let _session = handshake(socket).await;
                timeline.expect_state(ConnectionState::Connected).await;
            })
            .await;
        }

        // catches a handshake run on the accept loop: the next peer would wait for the stalled
        // one's timeout
        #[tokio::test(start_paused = true)]
        async fn a_stalled_handshake_does_not_hold_up_the_next_peer() {
            watchdog(async {
                let (server, mut timeline) = tls_server(outstation_config(), AddressFilter::Any);
                let (_handle, mut peers) = run_in_memory(server);
                // matches the outstation, which stays available, and never sends its ClientHello
                let (_stalled, _) = peers.connect(LOOPBACK);

                let (next, _) = peers.connect(LOOPBACK);
                let _session = handshake(next).await;
                timeline
                    .expect(Duration::ZERO, ConnectionState::Connected)
                    .await;
            })
            .await;
        }

        /// a peer that sends its ClientHello, sees the server answer, and goes no further, so
        /// its handshake holds a place
        async fn stall_after_hello(peers: &mut Peers) -> tokio::io::DuplexStream {
            let (mut peer, _) = peers.connect(LOOPBACK);
            peer.write_all(&client_hello()).await.unwrap();
            let mut record_type = [0; 1];
            peer.read_exact(&mut record_type).await.unwrap();
            assert_eq!(record_type, [HANDSHAKE_RECORD]);
            peer
        }

        // catches a full pool that waits for a place, or has one more than configured: the peer
        // over the limit would be closed only by a timeout. And one with a place fewer: the
        // second peer would get no answer to its ClientHello
        #[tokio::test(start_paused = true)]
        async fn a_peer_over_the_handshake_limit_is_closed_at_once() {
            watchdog(async {
                let (mut server, mut timeline) =
                    tls_server(outstation_config(), AddressFilter::Any);
                server.max_handshakes(NonZeroUsize::new(2).unwrap());
                let (_handle, mut peers) = run_in_memory(server);
                let _first = stall_after_hello(&mut peers).await;
                let _second = stall_after_hello(&mut peers).await;

                let (mut refused, _) = peers.connect(LOOPBACK);
                assert_closed(&mut refused).await;
                assert_eq!(timeline.now(), Duration::ZERO);
                timeline.assert_quiet();
            })
            .await;
        }

        // catches a handoff that ignores the order connections were accepted in: the older
        // connection, whose handshake finishes last, would replace the newer one
        #[tokio::test(start_paused = true)]
        async fn handshakes_finishing_out_of_order_leave_the_newer_connection() {
            watchdog(async {
                let (server, mut timeline) =
                    tls_server(quiet_outstation_1024(), AddressFilter::Any);
                let (_handle, mut peers) = run_in_memory(server);
                let (older, _) = peers.connect(LOOPBACK);
                let (newer, _) = peers.connect(LOOPBACK);
                let mut newer = handshake(newer).await;
                timeline
                    .expect(Duration::ZERO, ConnectionState::Connected)
                    .await;

                let mut older = handshake(older).await;
                assert_closed(&mut older).await;
                answers(&mut newer).await;
                timeline.assert_quiet();
            })
            .await;
        }

        // catches a failed handshake that ends the session, and an order recorded when a
        // handshake starts instead of when its connection is handed over: the older pending
        // connection, which succeeds after the newer one failed, would be closed
        #[tokio::test(start_paused = true)]
        async fn a_newer_failed_handshake_leaves_the_session_and_an_older_pending_one() {
            watchdog(async {
                let (server, mut timeline) =
                    tls_server(quiet_outstation_1024(), AddressFilter::Any);
                let (_handle, mut peers) = run_in_memory(server);
                let (first, _) = peers.connect(LOOPBACK);
                let mut first = handshake(first).await;
                timeline.expect_state(ConnectionState::Connected).await;

                let (pending, _) = peers.connect(LOOPBACK);
                // a DNP3 frame instead of a ClientHello
                let (mut failed, _) = peers.connect(LOOPBACK);
                failed.write_all(&MASTER_REQUEST).await.unwrap();
                assert_closed(&mut failed).await;
                answers(&mut first).await;
                timeline.assert_quiet();

                let mut pending = handshake(pending).await;
                timeline.expect_state(ConnectionState::Disconnected).await;
                timeline.expect_state(ConnectionState::Connected).await;
                answers(&mut pending).await;
            })
            .await;
        }

        // catches a finished handshake handed to another route than the one its peer matched,
        // such as the first one registered
        #[tokio::test(start_paused = true)]
        async fn a_finished_handshake_goes_to_the_outstation_its_peer_matched() {
            watchdog(async {
                let mut server = empty_tls_server();
                let mut other = add_outstation(&mut server, exact("192.0.2.1")).unwrap();
                let mut local = add_outstation(&mut server, exact("127.0.0.1")).unwrap();
                let (_handle, mut peers) = run_in_memory(server);

                let (peer, _) = peers.connect(LOOPBACK);
                let _session = handshake(peer).await;
                assert_eq!(local.recv().await, Some(ConnectionState::Connected));
                assert_eq!(other.try_recv(), Err(mpsc::error::TryRecvError::Empty));
            })
            .await;
        }

        // catches a handshake that gives up when its outstation is disabled, rather than shut
        // down: a disabled outstation still takes its connections, and this one is enabled again
        // before the handshake finishes
        #[tokio::test(start_paused = true)]
        async fn a_disable_and_an_enable_during_a_handshake_leave_it_served() {
            watchdog(async {
                let mut server = empty_tls_server();
                let (listener, mut timeline) = Timeline::new();
                let (channel, future) = add_outstation_no_spawn(
                    &mut server,
                    quiet_outstation_1024(),
                    NullApplication,
                    listener,
                    AddressFilter::Any,
                )
                .unwrap();
                tokio::spawn(future);
                let (_handle, mut peers) = run_in_memory(server);

                let (peer, _) = peers.connect(LOOPBACK);
                tokio::time::sleep(Duration::from_millis(1)).await;
                channel.disable();
                tokio::time::sleep(Duration::from_millis(1)).await;
                channel.enable();
                let mut peer = handshake(peer).await;
                timeline.expect_state(ConnectionState::Connected).await;
                answers(&mut peer).await;
            })
            .await;
        }

        // catches a handshake that the accept loop doesn't own: one that outlived it would hold
        // its peer until the timeout, as the outstation is still there
        #[tokio::test(start_paused = true)]
        async fn aborting_the_accept_loop_closes_its_pending_handshakes() {
            watchdog(async {
                let start = tokio::time::Instant::now();
                let mut server = empty_tls_server();
                let (_channel, adapter) = add_outstation_no_spawn(
                    &mut server,
                    outstation_config(),
                    NullApplication,
                    NullListener::create(),
                    AddressFilter::Any,
                )
                .unwrap();
                let (listener, mut peers) = FaultyListener::new(&[]);
                let (_handle, task) = server.router.accept_task(listener, None);
                let task = tokio::spawn(task.run());
                let mut stalled = stall_after_hello(&mut peers).await;

                task.abort();
                assert_closed(&mut stalled).await;
                assert_eq!(start.elapsed(), Duration::ZERO);
                // kept, and never run, until now, so the outstation stayed available
                drop(adapter);
            })
            .await;
        }

        // catches a handshake that outlives the server: it would hold its peer until the timeout
        #[tokio::test(start_paused = true)]
        async fn shutting_down_the_server_closes_its_pending_handshakes() {
            watchdog(async {
                let (server, mut timeline) = tls_server(outstation_config(), AddressFilter::Any);
                let (handle, mut peers) = run_in_memory(server);
                let mut stalled = stall_after_hello(&mut peers).await;

                handle.shutdown();
                assert_closed(&mut stalled).await;
                assert_eq!(timeline.now(), Duration::ZERO);
                timeline.assert_quiet();
            })
            .await;
        }

        #[tokio::test]
        async fn tls_server_runs_an_outstation_session() {
            watchdog(async {
                let config = crate::util::test_support::outstation_config(1024, 1);
                let (server, mut timeline) = tls_server(config, AddressFilter::Any);
                let (_handle, addr, _task) = run_on_loopback(server).await;
                let mut session = connect_tls(addr).await;
                timeline.expect_state(ConnectionState::Connected).await;

                // the outstation's null unsolicited response, then its answer to a request
                let mut null_unsolicited = [0; 17];
                session.read_exact(&mut null_unsolicited).await.unwrap();
                assert_eq!(null_unsolicited[..10], NULL_UNSOLICITED_HEADER);
                session.write_all(&MASTER_REQUEST).await.unwrap();
                session.flush().await.unwrap();
                let mut reply = [0; 10];
                session.read_exact(&mut reply).await.unwrap();
                assert_eq!(reply, OUTSTATION_REPLY);
            })
            .await;
        }

        #[tokio::test]
        async fn an_unmatched_tls_peer_is_closed_before_any_handshake() {
            watchdog(async {
                let filter = AddressFilter::Exact("192.0.2.1".parse().unwrap());
                let (_handle, addr, mut timeline, _task) = spawn_tls_server_with(filter).await;
                let mut peer = TcpStream::connect(addr).await.unwrap();
                // the server may already have closed the connection
                if let Err(err) = peer.write_all(&client_hello()).await {
                    assert!(is_closed(&err), "{err:?}");
                }

                // no ServerHello comes back before the connection closes
                let mut buffer = [0; 64];
                match peer.read(&mut buffer).await {
                    Ok(count) => assert_eq!(count, 0),
                    Err(err) => assert!(is_closed(&err), "{err:?}"),
                }
                timeline.assert_quiet();
            })
            .await;
        }

        #[tokio::test]
        async fn tls_server_closes_a_failed_handshake_at_once_and_accepts_the_next() {
            watchdog(async {
                let (_handle, addr, mut timeline) = spawn_tls_server().await;
                // a peer that sends a DNP3 frame instead of a ClientHello
                let mut plain = TcpStream::connect(addr).await.unwrap();
                plain
                    .write_all(&crate::util::test_support::MASTER_REQUEST)
                    .await
                    .unwrap();
                assert_closed(&mut plain).await;
                assert!(timeline.now() < secs(5));
                timeline.assert_quiet();

                let _session = connect_tls(addr).await;
                timeline.expect_state(ConnectionState::Connected).await;
            })
            .await;
        }
    }

    #[tokio::test]
    async fn ipv4_filters_match_ipv4_peers_on_a_dual_stack_listener() {
        let filters = [
            AddressFilter::Exact("127.0.0.1".parse().unwrap()),
            AddressFilter::AnyOf(["127.0.0.1".parse().unwrap()].into()),
            AddressFilter::WildcardIpv4("127.0.0.*".parse().unwrap()),
        ];
        for filter in filters {
            watchdog(async {
                let Ok(listener) = tokio::net::TcpListener::bind("[::]:0").await else {
                    return;
                };
                let port = listener.local_addr().unwrap().port();
                let Ok(_client) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await else {
                    // the platform doesn't accept IPv4 on an IPv6 socket
                    return;
                };
                let (server, mut states) = server_with_filter(filter);
                let (_handle, task) = server.router.accept_task(listener, None);
                tokio::spawn(task.run());

                assert_eq!(states.recv().await, Some(ConnectionState::Connected));
            })
            .await;
        }
    }

    fn exact(addr: &str) -> AddressFilter {
        AddressFilter::Exact(addr.parse().unwrap())
    }

    /// run the server on an in-memory listener, returning the handle that keeps it running and
    /// the peers that connect to it
    fn run_in_memory(server: Server) -> (ServerHandle, Peers) {
        let (listener, peers) = FaultyListener::new(&[]);
        let (handle, task) = server.router.accept_task(listener, None);
        tokio::spawn(task.run());
        (handle, peers)
    }

    #[tokio::test]
    async fn a_connection_goes_to_the_outstation_whose_filter_matches() {
        watchdog(async {
            let mut server = Server::new(
                TcpServer::new("127.0.0.1:0".parse().unwrap()),
                LinkErrorMode::Close,
            );
            // registered first, so routing that ignored the filters would pick it
            let mut other = add_outstation(&mut server, exact("192.0.2.1")).unwrap();
            let mut local = add_outstation(&mut server, exact("127.0.0.1")).unwrap();
            let (_handle, mut peers) = run_in_memory(server);

            let _client = peers.connect(LOOPBACK);
            assert_eq!(local.recv().await, Some(ConnectionState::Connected));
            assert_eq!(other.try_recv(), Err(mpsc::error::TryRecvError::Empty));
        })
        .await;
    }

    #[tokio::test]
    async fn a_connection_no_filter_matches_is_closed() {
        watchdog(async {
            let (server, mut states) = server_with_filter(exact("192.0.2.1"));
            let (_handle, mut peers) = run_in_memory(server);

            let (mut client, _) = peers.connect(LOOPBACK);
            let mut buffer = [0; 32];
            assert_eq!(
                tokio::io::AsyncReadExt::read(&mut client, &mut buffer)
                    .await
                    .unwrap(),
                0
            );
            assert_eq!(states.try_recv(), Err(mpsc::error::TryRecvError::Empty));
        })
        .await;
    }

    #[tokio::test]
    async fn a_filter_is_checked_against_every_registered_one() {
        // each conflicts with exactly one of the registered filters, in order
        let conflicting = ["127.0.0.1", "192.0.2.1", "10.0.0.7"];
        for addr in conflicting {
            let mut server = Server::new(
                TcpServer::new("127.0.0.1:0".parse().unwrap()),
                LinkErrorMode::Close,
            );
            add_outstation(&mut server, exact("127.0.0.1")).unwrap();
            add_outstation(&mut server, exact("192.0.2.1")).unwrap();
            add_outstation(
                &mut server,
                AddressFilter::WildcardIpv4("10.0.0.*".parse().unwrap()),
            )
            .unwrap();
            assert_eq!(
                add_outstation(
                    &mut server,
                    AddressFilter::AnyOf([addr.parse().unwrap()].into())
                )
                .err(),
                Some(FilterError),
                "{addr}"
            );
        }
    }

    #[tokio::test]
    async fn bind_serves_connections_on_the_bound_address() {
        watchdog(async {
            let (server, mut states) = server_with_outstation();
            let (handle, task) = server.bind().await.unwrap();
            tokio::spawn(task.run());
            let addr = handle.local_addr().unwrap();
            assert_ne!(addr.port(), 0);

            let _client = tokio::net::TcpStream::connect(addr).await.unwrap();
            assert_eq!(states.recv().await, Some(ConnectionState::Connected));
        })
        .await;
    }

    /// Bind `server`, connect to it, and return whether the connection its accept loop accepts
    /// has `TCP_NODELAY` set
    async fn accepted_no_delay(server: TcpServer) -> bool {
        let server = Server::new(server, LinkErrorMode::Close);
        let (handle, task) = server.bind().await.unwrap();
        let AcceptTask {
            mut router,
            listener,
            mut shutdown_rx,
        } = task.inner;
        let mut acceptor = Acceptor::new(listener);
        let _client = tokio::net::TcpStream::connect(handle.local_addr().unwrap())
            .await
            .unwrap();
        match router.next_event(&mut acceptor, &mut shutdown_rx).await {
            Ok(Event::Accepted(accepted, _)) => accepted.nodelay().unwrap(),
            _ => panic!("no connection accepted"),
        }
    }

    // catches an accepted connection whose TCP_NODELAY ignores the server's setting
    #[tokio::test]
    async fn accepted_connections_get_the_no_delay_of_their_server() {
        watchdog(async {
            let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
            assert!(accepted_no_delay(TcpServer::new(addr)).await);
            assert!(!accepted_no_delay(TcpServer::new(addr).no_delay(false)).await);
        })
        .await;
    }

    #[tokio::test]
    async fn bind_reports_an_address_in_use() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Server::new(
            TcpServer::new(listener.local_addr().unwrap()),
            LinkErrorMode::Close,
        );

        let err = server.bind().await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
    }

    #[tokio::test(start_paused = true)]
    async fn accepts_after_accept_errors() {
        watchdog(async {
            let (listener, mut peers) = FaultyListener::new(&[UNKNOWN, RESET, UNKNOWN]);
            let _client = peers.connect(LOOPBACK);
            let (server, mut states) = server_with_outstation();
            let (_handle, task) = server.router.accept_task(listener, None);
            tokio::spawn(task.run());

            expect_attempt_gaps(
                &mut peers.attempts,
                &[ACCEPT_ERROR_DELAY, Duration::ZERO, ACCEPT_ERROR_DELAY],
            )
            .await;
            assert_eq!(states.recv().await, Some(ConnectionState::Connected));
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_handle_during_accept_error_delay_stops_server() {
        watchdog(async {
            let (listener, mut peers) = FaultyListener::new(&[UNKNOWN]);
            let (server, _states) = server_with_outstation();
            let (handle, task) = server.router.accept_task(listener, None);
            let task = tokio::spawn(task.run());

            let failed_at = peers.attempts.recv().await.unwrap();
            tokio::time::advance(Duration::from_millis(500)).await;
            assert!(!task.is_finished());

            drop(handle);
            task.await.unwrap();
            assert!(failed_at.elapsed() < ACCEPT_ERROR_DELAY);
            assert_eq!(peers.attempts.recv().await, None);
        })
        .await;
    }

    #[tokio::test]
    async fn dropping_handle_during_connection_errors_stops_server() {
        static RESETS: [Fault; 1000] = [RESET; 1000];
        watchdog(async {
            let (listener, mut peers) = FaultyListener::new(&RESETS);
            let (server, _states) = server_with_outstation();
            let (handle, task) = server.router.accept_task(listener, None);
            let task = tokio::spawn(task.run());

            peers.attempts.recv().await.unwrap();
            drop(handle);
            task.await.unwrap();
            let mut count = 1;
            while peers.attempts.recv().await.is_some() {
                count += 1;
            }
            assert!(count < RESETS.len(), "{count}");
        })
        .await;
    }

    // catches a server that opens a socket of its own instead of the listener it was given, and
    // one that doesn't stop when its handle is dropped
    #[tokio::test]
    async fn a_server_from_a_listener_accepts_on_it_and_stops_with_its_handle() {
        watchdog(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let mut server = Server::new(TcpServer::from_listener(listener), LinkErrorMode::Close);
            let mut states = add_outstation(&mut server, AddressFilter::Any).unwrap();
            let (handle, task) = server.bind().await.unwrap();
            assert_eq!(handle.local_addr(), Some(addr));
            let task = tokio::spawn(task.run());

            let _client = tokio::net::TcpStream::connect(addr).await.unwrap();
            assert_eq!(states.recv().await, Some(ConnectionState::Connected));
            drop(handle);
            let Shutdown { .. } = task.await.unwrap();
        })
        .await;
    }

    // catches a server that keeps the filter of an outstation it no longer has: one shut down, or
    // whose task was dropped, before the server ever accepted a connection
    #[tokio::test]
    async fn an_outstation_gone_before_the_server_runs_frees_its_filter() {
        let mut server = Server::new(
            TcpServer::new("127.0.0.1:0".parse().unwrap()),
            LinkErrorMode::Close,
        );
        let builder = || outstation_builder(outstation_config());

        let (first, channel, _) = builder();
        let task = server
            .add_channel(first, AddressFilter::Any, NullListener::create())
            .unwrap();
        drop(task);
        drop(channel);
        let (second, channel, _) = builder();
        let _task = server
            .add_channel(second, AddressFilter::Any, NullListener::create())
            .unwrap();

        channel.shutdown();
        let (third, _channel, _) = builder();
        let _third = server
            .add_channel(third, AddressFilter::Any, NullListener::create())
            .unwrap();
    }

    // catches an outstation task that needs its server, or its handle, to finish
    #[tokio::test]
    async fn an_outstation_task_ends_without_its_server_once_its_handle_is_dropped() {
        watchdog(async {
            let mut server = Server::new(
                TcpServer::new("127.0.0.1:0".parse().unwrap()),
                LinkErrorMode::Close,
            );
            let (handle, future) = add_outstation_no_spawn(
                &mut server,
                outstation_config(),
                NullApplication,
                NullListener::create(),
                AddressFilter::Any,
            )
            .unwrap();
            drop(handle);
            drop(server);
            tokio::spawn(future).await.unwrap();
        })
        .await;
    }

    /// How the server hands connections to an outstation, ends them and reports them, over
    /// in-memory connections. The clock is paused and only advances once every task is idle, so
    /// after a sleep the server and the outstation have processed everything sent before it.
    mod sessions {
        use super::*;
        use crate::decode::DecodeLevel;
        use crate::tcp::accept::test_util::assert_closed;
        use crate::util::test_support::{
            segment_frame, transport_header, Timeline, MASTER_USER_DATA, OUTSTATION_USER_DATA,
        };
        use tokio::sync::oneshot;
        use tokio::task::JoinHandle;

        const START: Duration = Duration::ZERO;
        const SETTLE: Duration = Duration::from_millis(1);

        struct Fixture {
            server: ServerHandle,
            server_task: JoinHandle<Shutdown>,
            channel: OutstationChannel,
            outstation: OutstationHandle,
            outstation_task: JoinHandle<()>,
            states: Timeline<ConnectionState>,
            peers: Peers,
        }

        /// a server in `LinkErrorMode::Close` with outstation 1024, enabled, which sends nothing
        /// until it is asked, running on an in-memory listener
        fn spawn() -> Fixture {
            spawn_with_app(NullApplication, |task| tokio::spawn(task.run()))
        }

        /// [`spawn`] with an outstation whose application is `application`, which `run` spawns,
        /// so the application's type is concrete where it's spawned
        fn spawn_with_app<A, R>(application: A, run: R) -> Fixture
        where
            A: OutstationApplication,
            R: FnOnce(OutstationTask<A>) -> JoinHandle<()>,
        {
            let fixture = spawn_disabled(application, run);
            fixture.channel.enable();
            fixture
        }

        /// [`spawn_with_app`] with the outstation as its server starts it: disabled
        fn spawn_disabled<A, R>(application: A, run: R) -> Fixture
        where
            A: OutstationApplication,
            R: FnOnce(OutstationTask<A>) -> JoinHandle<()>,
        {
            let (listener, states) = Timeline::new();
            spawn_listening(listener, states, application, run)
        }

        /// [`spawn_disabled`] with an outstation that reports its connections to `listener`
        fn spawn_listening<A, R>(
            listener: Box<dyn Listener<ConnectionState>>,
            states: Timeline<ConnectionState>,
            application: A,
            run: R,
        ) -> Fixture
        where
            A: OutstationApplication,
            R: FnOnce(OutstationTask<A>) -> JoinHandle<()>,
        {
            let config = quiet_outstation_1024();
            let mut server = Server::new(
                TcpServer::new("127.0.0.1:0".parse().unwrap()),
                LinkErrorMode::Close,
            );
            let (builder, channel, outstation) = single_outstation(config, application);
            let task = server
                .add_channel(builder, AddressFilter::Any, listener)
                .unwrap();
            let outstation_task = run(task);
            let (accept, peers) = FaultyListener::new(&[]);
            let (server, task) = server.router.accept_task(accept, None);
            Fixture {
                server,
                server_task: tokio::spawn(task.run()),
                channel,
                outstation,
                outstation_task,
                states,
                peers,
            }
        }

        async fn settle() {
            tokio::time::sleep(SETTLE).await;
        }

        #[tokio::test(start_paused = true)]
        async fn a_new_connection_replaces_the_session() {
            watchdog(async {
                let mut fixture = spawn();
                let (mut first, _) = fixture.peers.connect(LOOPBACK);
                answers(&mut first).await;
                fixture
                    .states
                    .expect(START, ConnectionState::Connected)
                    .await;

                let (mut second, _) = fixture.peers.connect(LOOPBACK);
                answers(&mut second).await;
                fixture
                    .states
                    .expect(START, ConnectionState::Disconnected)
                    .await;
                fixture
                    .states
                    .expect(START, ConnectionState::Connected)
                    .await;
                assert_closed(&mut first).await;

                settle().await;
                fixture.states.assert_quiet();
                answers(&mut second).await;
            })
            .await;
        }

        #[tokio::test(start_paused = true)]
        async fn a_corrupt_frame_ends_the_session_and_the_next_connection_is_served() {
            watchdog(async {
                let mut fixture = spawn();
                let (mut first, _) = fixture.peers.connect(LOOPBACK);
                fixture
                    .states
                    .expect(START, ConnectionState::Connected)
                    .await;

                let mut corrupt = MASTER_REQUEST;
                corrupt[9] ^= 0xFF;
                first.write_all(&corrupt).await.unwrap();
                assert_closed(&mut first).await;
                fixture
                    .states
                    .expect(START, ConnectionState::Disconnected)
                    .await;

                let (mut second, _) = fixture.peers.connect(LOOPBACK);
                answers(&mut second).await;
                fixture
                    .states
                    .expect(START, ConnectionState::Connected)
                    .await;
            })
            .await;
        }

        #[tokio::test(start_paused = true)]
        async fn disabling_closes_the_session_and_connections_until_enabled() {
            watchdog(async {
                let mut fixture = spawn();
                let (mut first, _) = fixture.peers.connect(LOOPBACK);
                fixture
                    .states
                    .expect(START, ConnectionState::Connected)
                    .await;

                fixture.channel.disable();
                assert_closed(&mut first).await;
                fixture
                    .states
                    .expect(START, ConnectionState::Disconnected)
                    .await;

                // a connection while disabled is closed without starting a session
                let (mut second, _) = fixture.peers.connect(LOOPBACK);
                settle().await;
                fixture.states.assert_quiet();
                assert_closed(&mut second).await;

                fixture.channel.enable();
                settle().await;
                let (mut third, _) = fixture.peers.connect(LOOPBACK);
                answers(&mut third).await;
                fixture
                    .states
                    .expect(Duration::from_millis(2), ConnectionState::Connected)
                    .await;
            })
            .await;
        }

        /// Holds the report of a disconnection until released
        struct HoldsDisconnected(Option<oneshot::Receiver<()>>);

        impl Listener<ConnectionState> for HoldsDisconnected {
            fn update(&mut self, state: ConnectionState) -> MaybeAsync<()> {
                match (state, self.0.take()) {
                    (ConnectionState::Disconnected, Some(released)) => {
                        MaybeAsync::asynchronous(async move { released.await.unwrap() })
                    }
                    (_, released) => {
                        self.0 = released;
                        MaybeAsync::ready(())
                    }
                }
            }
        }

        // catches an outstation that keeps a session's connection open until its listener has
        // heard of the disconnection: a listener that takes its time would hold the master's
        // connection open after the session ended
        #[tokio::test(start_paused = true)]
        async fn a_session_that_ends_closes_its_connection_before_the_listener_hears_of_it() {
            watchdog(async {
                let (release, released) = oneshot::channel();
                let listener = Box::new(HoldsDisconnected(Some(released)));
                let (_unused, states) = Timeline::new();
                let run = |task: OutstationTask<_>| tokio::spawn(task.run());
                let mut fixture = spawn_listening(listener, states, NullApplication, run);
                fixture.channel.enable();
                let (mut peer, _) = fixture.peers.connect(LOOPBACK);
                answers(&mut peer).await;

                fixture.channel.disable();
                // closed while the listener still holds the report
                let closed = tokio::time::timeout(SETTLE, assert_closed(&mut peer)).await;
                assert_eq!(closed, Ok(()));
                release.send(()).unwrap();
            })
            .await;
        }

        // catches an outstation that leaves its handle's queue unread while it waits for a
        // connection: the call that found the queue full would wait for one
        #[tokio::test(start_paused = true)]
        async fn an_idle_outstation_takes_the_decode_levels_its_handle_sets() {
            watchdog(async {
                let fixture = spawn();
                let set_levels = async {
                    for _ in 0..64 {
                        let level = DecodeLevel::nothing();
                        fixture.channel.set_decode_level(level).await.unwrap();
                    }
                };
                // far more than the queue holds
                let set = tokio::time::timeout(SETTLE, set_levels).await;
                assert_eq!(set, Ok(()));
            })
            .await;
        }

        // catches an outstation that its server starts enabled
        #[tokio::test(start_paused = true)]
        async fn an_outstation_closes_its_connections_until_it_is_enabled() {
            watchdog(async {
                let mut fixture = spawn_disabled(NullApplication, |task| tokio::spawn(task.run()));
                let (mut first, _) = fixture.peers.connect(LOOPBACK);
                assert_closed(&mut first).await;
                fixture.states.assert_quiet();

                fixture.channel.enable();
                let (mut second, _) = fixture.peers.connect(LOOPBACK);
                answers(&mut second).await;
                fixture
                    .states
                    .expect(START, ConnectionState::Connected)
                    .await;
            })
            .await;
        }

        // catches an outstation that takes a connection without marking the disables made
        // before it as seen, whose session would stop at its first wait, and one that waits for
        // a connection with a wait that a disable ends, which would spin after the pair
        #[tokio::test(start_paused = true)]
        async fn a_disable_then_an_enable_while_idle_leaves_the_next_connection_served() {
            watchdog(async {
                let mut fixture = spawn();
                settle().await;
                fixture.channel.disable();
                fixture.channel.enable();

                let (mut peer, _) = fixture.peers.connect(LOOPBACK);
                answers(&mut peer).await;
                fixture
                    .states
                    .expect(SETTLE, ConnectionState::Connected)
                    .await;
                settle().await;
                fixture.states.assert_quiet();
                answers(&mut peer).await;
            })
            .await;
        }

        #[tokio::test(start_paused = true)]
        async fn shutting_down_an_idle_outstation_ends_its_task_and_closes_later_connections() {
            watchdog(async {
                let mut fixture = spawn();
                fixture.channel.shutdown();
                fixture.outstation_task.await.unwrap();

                let (mut peer, _) = fixture.peers.connect(LOOPBACK);
                assert_closed(&mut peer).await;
                fixture.states.assert_quiet();
                // the server keeps running
                assert!(!fixture.server_task.is_finished());
            })
            .await;
        }

        #[tokio::test(start_paused = true)]
        async fn dropping_the_server_handle_ends_an_idle_outstation() {
            watchdog(async {
                let mut fixture = spawn();
                drop(fixture.server);
                let Shutdown { .. } = fixture.server_task.await.unwrap();
                fixture.outstation_task.await.unwrap();
                assert_eq!(fixture.states.now(), START);
                fixture.states.assert_quiet();
            })
            .await;
        }

        /// Application whose `write_device_attr` signals entry and waits on a gate before
        /// completing, used to test that input being handled finishes before TCP connection
        /// replacement or shutdown.
        struct GatedAttrApp {
            started: Option<tokio::sync::oneshot::Sender<()>>,
            gate: Option<tokio::sync::oneshot::Receiver<bool>>,
        }

        impl OutstationApplication for GatedAttrApp {
            async fn write_device_attr(&mut self, _attr: crate::app::attr::Attribute<'_>) -> bool {
                if let Some(started) = self.started.take() {
                    let _sent: Result<(), ()> = started.send(());
                }
                match self.gate.take() {
                    Some(rx) => rx.await.unwrap_or(false),
                    None => true,
                }
            }
        }

        fn frame(from_master: bool, seq: u8, app: &[u8]) -> Vec<u8> {
            let (control, dest, src) = if from_master {
                (MASTER_USER_DATA, 1024, 1)
            } else {
                (OUTSTATION_USER_DATA, 1, 1024)
            };
            segment_frame(control, dest, src, transport_header(true, true, seq), app)
        }

        fn write_attr_frame() -> Vec<u8> {
            frame(
                true,
                0,
                &[0xC0, 0x02, 0, 246, 0x00, 0x00, 0x00, 0x01, 2, b'o', b'k'],
            )
        }

        fn read_attr_frame() -> Vec<u8> {
            frame(true, 1, &[0xC1, 0x01, 0, 246, 0x00, 0x00, 0x00])
        }

        fn expected_read_attr_reply() -> Vec<u8> {
            frame(
                false,
                0,
                &[
                    0xC1, 0x81, 0x80, 0x00, 0, 246, 0x00, 0x00, 0x00, 0x01, 2, b'o', b'k',
                ],
            )
        }

        /// [`spawn`] with an outstation whose `write_device_attr` callback holds its session
        /// until the gate returned opens: a peer that connected and is in that callback, and the
        /// gate
        async fn spawn_held_in_a_write() -> (
            Fixture,
            tokio::io::DuplexStream,
            tokio::sync::oneshot::Sender<bool>,
        ) {
            use crate::app::attr::{AttrProp, AttrSet, OwnedAttrValue, OwnedAttribute};
            let (started_tx, started) = tokio::sync::oneshot::channel();
            let (gate, gate_rx) = tokio::sync::oneshot::channel();
            let app = GatedAttrApp {
                started: Some(started_tx),
                gate: Some(gate_rx),
            };
            let mut fixture = spawn_with_app(app, |task| tokio::spawn(task.run()));
            fixture.outstation.transaction(|db| {
                db.define_attr(
                    AttrProp::writable(),
                    OwnedAttribute::new(
                        AttrSet::Default,
                        246,
                        OwnedAttrValue::VisibleString("init".to_string()),
                    ),
                )
                .unwrap();
            });

            let (mut peer, _) = fixture.peers.connect(LOOPBACK);
            fixture
                .states
                .expect(START, ConnectionState::Connected)
                .await;
            peer.write_all(&write_attr_frame()).await.unwrap();
            started.await.unwrap();
            (fixture, peer, gate)
        }

        #[tokio::test(start_paused = true)]
        async fn input_being_handled_completes_before_new_connection_switches_session() {
            watchdog(async {
                let (mut fixture, mut first, gate) = spawn_held_in_a_write().await;

                // Connect a second peer while the input is being handled.
                let (mut second, _) = fixture.peers.connect(LOOPBACK);
                settle().await;
                // Connection switch must wait for the in-flight callback to finish.
                fixture.states.assert_quiet();

                // Release the callback: `send` succeeds only because the future was not dropped.
                gate.send(true).unwrap();
                fixture
                    .states
                    .expect(SETTLE, ConnectionState::Disconnected)
                    .await;
                fixture
                    .states
                    .expect(SETTLE, ConnectionState::Connected)
                    .await;
                assert_closed(&mut first).await;

                // On the new connection, reading g0v246 returns the persisted value "ok".
                second.write_all(&read_attr_frame()).await.unwrap();
                let expected = expected_read_attr_reply();
                let mut reply = vec![0u8; expected.len()];
                second.read_exact(&mut reply).await.unwrap();
                assert_eq!(reply, expected);
            })
            .await;
        }

        #[tokio::test(start_paused = true)]
        async fn input_being_handled_completes_before_shutdown_ends_session() {
            watchdog(async {
                let (mut fixture, _first, gate) = spawn_held_in_a_write().await;

                // Request shutdown while the input is being handled.
                fixture.channel.shutdown();
                settle().await;
                assert!(!fixture.outstation_task.is_finished());

                // Release the callback: `send` succeeds only because the future was not dropped.
                gate.send(true).unwrap();
                fixture.outstation_task.await.unwrap();
                fixture
                    .states
                    .expect(SETTLE, ConnectionState::Disconnected)
                    .await;
            })
            .await;
        }

        /// Connect a replacement while a session is held in a callback, `stop` the channel and
        /// release the callback: the replacement wins over the stop, and is closed with the
        /// session without being reported
        async fn close_a_replacement_that_arrives_with(stop: fn(&OutstationChannel)) -> Fixture {
            let (mut fixture, mut first, gate) = spawn_held_in_a_write().await;
            let (mut second, _) = fixture.peers.connect(LOOPBACK);
            settle().await;
            stop(&fixture.channel);

            gate.send(true).unwrap();
            fixture
                .states
                .expect(SETTLE, ConnectionState::Disconnected)
                .await;
            assert_closed(&mut first).await;
            assert_closed(&mut second).await;
            settle().await;
            fixture.states.assert_quiet();
            fixture
        }

        // catches a replacement served without the admission a new connection gets, or with only
        // a check for a shutdown: it would be reported `Connected`
        #[tokio::test(start_paused = true)]
        async fn a_replacement_that_arrives_with_a_disable_is_closed_unreported() {
            watchdog(async {
                let fixture =
                    close_a_replacement_that_arrives_with(OutstationChannel::disable).await;
                assert!(!fixture.outstation_task.is_finished());
            })
            .await;
        }

        // catches a replacement served without the admission a new connection gets, or with only
        // a check for a disable: it would be reported `Connected`
        #[tokio::test(start_paused = true)]
        async fn a_replacement_that_arrives_with_a_shutdown_is_closed_unreported() {
            watchdog(async {
                let fixture =
                    close_a_replacement_that_arrives_with(OutstationChannel::shutdown).await;
                fixture.outstation_task.await.unwrap();
            })
            .await;
        }

        /// Reports each state, and holds the first `Connected` callback until the gate opens
        struct HeldConnected {
            entered: Option<tokio::sync::oneshot::Sender<()>>,
            gate: Option<tokio::sync::oneshot::Receiver<()>>,
        }

        impl Listener<ConnectionState> for HeldConnected {
            fn update(&mut self, value: ConnectionState) -> MaybeAsync<()> {
                let (Some(entered), Some(gate)) = (self.entered.take(), self.gate.take()) else {
                    return MaybeAsync::ready(());
                };
                assert_eq!(value, ConnectionState::Connected);
                MaybeAsync::asynchronous(async move {
                    entered.send(()).unwrap();
                    gate.await.unwrap();
                })
            }
        }

        /// another outstation's peer address
        const SIBLING: std::net::IpAddr =
            std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1));

        // catches a handoff that isn't raced against its outstation stopping: with the adapter
        // held in a callback, the handoff queue is full and the accept loop is blocked in the next
        // send when the outstation stops, so the sibling would never be served
        #[tokio::test(start_paused = true)]
        async fn a_stopped_outstation_held_in_a_callback_does_not_hold_up_its_siblings() {
            watchdog(async {
                let mut server = Server::new(
                    TcpServer::new("127.0.0.1:0".parse().unwrap()),
                    LinkErrorMode::Close,
                );
                let (entered_tx, entered) = tokio::sync::oneshot::channel();
                let (open, gate) = tokio::sync::oneshot::channel();
                let (stopped, future) = add_outstation_no_spawn(
                    &mut server,
                    outstation_config(),
                    NullApplication,
                    Box::new(HeldConnected {
                        entered: Some(entered_tx),
                        gate: Some(gate),
                    }),
                    AddressFilter::Exact(LOOPBACK),
                )
                .unwrap();
                let stopped_task = tokio::spawn(future);
                let mut sibling =
                    add_outstation(&mut server, AddressFilter::Exact(SIBLING)).unwrap();
                let (_handle, mut peers) = run_in_memory(server);

                let (_held, _) = peers.connect(LOOPBACK);
                entered.await.unwrap();
                // one more than the handoff queue holds
                let waiting: Vec<_> = (0..17).map(|_| peers.connect(LOOPBACK)).collect();
                tokio::time::sleep(SETTLE).await;
                stopped.shutdown();

                let (_served, _) = peers.connect(SIBLING);
                assert_eq!(sibling.recv().await, Some(ConnectionState::Connected));
                // and a later connection for the stopped outstation is closed
                let (mut late, _) = peers.connect(LOOPBACK);
                assert_closed(&mut late).await;
                drop(waiting);

                open.send(()).unwrap();
                stopped_task.await.unwrap();
            })
            .await;
        }

        // catches a server that drops the newest connection, or queues every one, while its
        // outstation is held in a callback: once released, it should serve only the newest
        #[tokio::test(start_paused = true)]
        async fn an_outstation_held_in_a_callback_then_serves_the_newest_connection() {
            watchdog(async {
                let mut server = Server::new(
                    TcpServer::new("127.0.0.1:0".parse().unwrap()),
                    LinkErrorMode::Close,
                );
                let (entered_tx, entered) = tokio::sync::oneshot::channel();
                let (open, gate) = tokio::sync::oneshot::channel();
                let (_handle, future) = add_outstation_no_spawn(
                    &mut server,
                    quiet_outstation_1024(),
                    NullApplication,
                    Box::new(HeldConnected {
                        entered: Some(entered_tx),
                        gate: Some(gate),
                    }),
                    AddressFilter::Exact(LOOPBACK),
                )
                .unwrap();
                tokio::spawn(future);
                let (_handle, mut peers) = run_in_memory(server);

                let (_held, _) = peers.connect(LOOPBACK);
                entered.await.unwrap();
                let mut waiting: Vec<_> = (0..17).map(|_| peers.connect(LOOPBACK).0).collect();
                let mut newest = waiting.pop().unwrap();
                // each newer connection closes the one before it while the callback still holds
                // the outstation
                for older in &mut waiting {
                    assert_closed(older).await;
                }
                open.send(()).unwrap();

                newest.write_all(&MASTER_REQUEST).await.unwrap();
                let mut reply = [0; OUTSTATION_REPLY.len()];
                newest.read_exact(&mut reply).await.unwrap();
                assert_eq!(reply, OUTSTATION_REPLY);
            })
            .await;
        }

        // catches a handoff that waits for space in a full queue: an outstation whose task hasn't
        // run fills its queue, and waiting for it would hold up the accept loop and every sibling
        #[tokio::test(start_paused = true)]
        async fn an_outstation_whose_task_is_not_running_does_not_hold_up_its_siblings() {
            watchdog(async {
                let mut server = Server::new(
                    TcpServer::new("127.0.0.1:0".parse().unwrap()),
                    LinkErrorMode::Close,
                );
                let (_held, _never_run) = add_outstation_no_spawn(
                    &mut server,
                    outstation_config(),
                    NullApplication,
                    NullListener::create(),
                    AddressFilter::Exact(LOOPBACK),
                )
                .unwrap();
                let mut sibling =
                    add_outstation(&mut server, AddressFilter::Exact(SIBLING)).unwrap();
                let (_handle, mut peers) = run_in_memory(server);

                // one more than the handoff queue holds
                let waiting: Vec<_> = (0..17).map(|_| peers.connect(LOOPBACK)).collect();
                tokio::time::sleep(SETTLE).await;
                let (_served, _) = peers.connect(SIBLING);
                assert_eq!(sibling.recv().await, Some(ConnectionState::Connected));
                drop(waiting);
            })
            .await;
        }

        // catches a handle whose `shutdown` doesn't reach the accept loop: the handle is alive
        #[tokio::test(start_paused = true)]
        async fn shutting_down_the_server_ends_it_and_its_outstations() {
            watchdog(async {
                let fixture = spawn();
                fixture.server.shutdown();
                let Shutdown { .. } = fixture.server_task.await.unwrap();
                fixture.outstation_task.await.unwrap();
            })
            .await;
        }
    }
}
