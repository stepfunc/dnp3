// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::Period;
use crate::link::EndpointAddress;
use crate::phys::PhysLayer;
use crate::session::connection::{run_connection, Connection, OpenError};
use crate::session::RoleSession;
use crate::tcp::no_delay::configure_no_delay;
use crate::tcp::{
    ChannelLoggingMode, ClientState, ConnectError, ConnectionInfo, Endpoint, TcpClient,
};
use crate::util::deadline;
use crate::util::lifecycle::RunError;
use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::{TcpSocket, TcpStream};

#[cfg(test)]
use tests::connect;
#[cfg(test)]
pub(crate) use tests::{canned, lookup_host, BLACK_HOLE};

#[cfg(not(test))]
fn connect(
    socket: TcpSocket,
    addr: SocketAddr,
) -> impl Future<Output = std::io::Result<TcpStream>> {
    socket.connect(addr)
}

pub(crate) struct ClientTask<S> {
    session: S,
    link: TcpClient,
}

/// A connection the handler's endpoint accepted
struct Connected {
    phys: PhysLayer,
    addr: SocketAddr,
    endpoint: Endpoint,
    /// The master address the handler supplied with the endpoint, if it did
    master_address: Option<EndpointAddress>,
}

impl<S: RoleSession> ClientTask<S> {
    /// A task running `session` over connections that `client` makes; the session already has the
    /// client's link error mode
    pub(crate) fn new(session: S, client: TcpClient) -> Self {
        Self {
            session,
            link: client,
        }
    }

    // an `async fn` would hold `self` twice, about 1 KB more
    pub(crate) fn run(mut self) -> impl Future<Output = ()> {
        async move {
            run_connection(&mut self).await;
            self.session.finish().await;
            self.link.listener.update_boxed(ClientState::Shutdown).await;
        }
    }
}

// here and not beside the type, since the module is the log's target
impl ChannelLoggingMode {
    /// Log a failed attempt to connect, whose cause nothing else reports
    fn log_failed_attempt(self, args: std::fmt::Arguments<'_>) {
        match self {
            Self::Verbose => tracing::warn!("{args}"),
            Self::StateChanges => tracing::debug!("{args}"),
        }
    }
}

impl TcpClient {
    /// Connect to the first endpoint of the handler's that accepts, or fail with the delay the
    /// handler asks for once it has none left to try. Its caller cancels it for a stop
    async fn connect_loop(&mut self) -> Result<Connected, OpenError> {
        loop {
            let conn_info = self.handler.next().map_err(OpenError::Retry)?;
            if let Some((phys, addr)) = self.connect_to_endpoint(&conn_info).await {
                self.handler.connected(addr, conn_info.endpoint.host_name());
                return Ok(Connected {
                    phys,
                    addr,
                    endpoint: conn_info.endpoint,
                    master_address: conn_info.master_address,
                });
            }
            // an attempt can fail without waiting, and this future is polled ahead of the
            // handles' queue: yielding lets a stop be seen, and the queue be read, before the
            // handler is asked again
            tokio::task::yield_now().await;
        }
    }

    async fn connect_to_endpoint(
        &mut self,
        info: &ConnectionInfo,
    ) -> Option<(PhysLayer, SocketAddr)> {
        let addrs = match info.endpoint.resolve().await {
            Ok(addrs) => addrs,
            Err(err) => {
                self.channel_logging
                    .log_failed_attempt(format_args!("unable to resolve {}: {err}", info.endpoint));
                if let Some(name) = info.endpoint.host_name() {
                    self.handler.resolution_failed(name);
                }
                return None;
            }
        };
        for addr in addrs {
            if let Some(phys) = self.connect_to_addr(addr, info).await {
                return Some((phys, addr));
            }
        }
        None
    }

    async fn connect_to_addr(
        &mut self,
        addr: SocketAddr,
        info: &ConnectionInfo,
    ) -> Option<PhysLayer> {
        let hostname = info.endpoint.host_name();
        match hostname {
            None => tracing::debug!("connecting to {addr}"),
            Some(_) => tracing::debug!("connecting to {addr} ({})", info.endpoint),
        }
        self.handler.connecting(addr, hostname);

        match self
            .connect_socket(addr, info.timeout, info.local_endpoint)
            .await
        {
            Ok(phys) => {
                tracing::info!("connected to {addr}");
                Some(phys)
            }
            Err(err) => {
                self.channel_logging
                    .log_failed_attempt(format_args!("failed to connect to {addr}: {err}"));
                self.handler.connect_failed(addr, hostname);
                None
            }
        }
    }

    async fn connect_socket(
        &mut self,
        addr: SocketAddr,
        timeout: Option<Period>,
        local_endpoint: Option<SocketAddr>,
    ) -> Result<PhysLayer, ConnectError> {
        let socket = open_socket(addr, local_endpoint)?;
        let fut = connect(socket, addr);
        let result = match timeout {
            None => fut.await,
            Some(timeout) => deadline::timeout(timeout, fut)
                .await
                .map_err(|_| ConnectError::Timeout(timeout))?,
        };
        let stream = result.map_err(ConnectError::Connect)?;

        configure_no_delay(self.no_delay, &stream);

        self.post_connection.post_connect(stream).await
    }
}

/// A socket to connect to `addr` with, bound to `local` if it's set
fn open_socket(addr: SocketAddr, local: Option<SocketAddr>) -> Result<TcpSocket, ConnectError> {
    let socket = if addr.is_ipv4() {
        TcpSocket::new_v4()
    } else {
        TcpSocket::new_v6()
    }
    .map_err(ConnectError::Socket)?;
    if let Some(local) = local {
        socket
            .bind(local)
            .map_err(|err| ConnectError::Bind(local, err))?;
    }
    Ok(socket)
}

impl<S: RoleSession> Connection for ClientTask<S> {
    type Role = S;
    type Peer = (SocketAddr, Endpoint);

    fn session(&mut self) -> &mut S {
        &mut self.session
    }

    async fn disabled(&mut self) {
        self.link.listener.update_boxed(ClientState::Disabled).await;
    }

    async fn open(&mut self) -> Result<(PhysLayer, Self::Peer), OpenError> {
        // the listener hears of the attempt and of its outcome outside the connect, which a stop
        // cancels
        self.link.connecting().await;
        let result = connect_taking_messages(&mut self.session, &mut self.link).await;
        let connected = self.link.opened(result).await?;
        if let Some(address) = connected.master_address {
            self.session.set_master_address(address);
        }
        Ok((connected.phys, (connected.addr, connected.endpoint)))
    }

    async fn failed(&mut self, peer: Self::Peer, err: RunError) -> Duration {
        self.link.failed(peer, err).await
    }
}

/// Connect as `link` does, taking the handles' messages offline meanwhile, as the wait before a
/// retry does: management calls apply and return at once, and the requests taken fail for want
/// of a connection instead of being held until there is one
///
/// A disable or a shutdown cancels resolving, connecting and any TLS handshake. The handler's
/// callbacks are synchronous, so none is interrupted, and a cancelled attempt is not a failed
/// one: the handler hears nothing more of it. Biased: the connect resolves once, so ahead of the queue it can't starve it,
/// while handle calls that keep the queue ready would hold off a connect behind it. So a request
/// queued as the connect completes is taken by the session, and runs.
async fn connect_taking_messages<S: RoleSession>(
    session: &mut S,
    link: &mut TcpClient,
) -> Result<Connected, OpenError> {
    let (run, offline) = session.offline();
    tokio::select! {
        biased;
        reason = run.stopped() => Err(OpenError::Stop(reason)),
        res = link.connect_loop() => res,
        shutdown = offline => Err(OpenError::Stop(shutdown.into())),
    }
}

impl TcpClient {
    async fn connecting(&mut self) {
        self.listener.update_boxed(ClientState::Connecting).await;
    }

    /// Tell the listener how an attempt to connect ended, unless a stop cancelled it
    async fn opened(
        &mut self,
        result: Result<Connected, OpenError>,
    ) -> Result<Connected, OpenError> {
        match result {
            Ok(connected) => {
                self.listener.update_boxed(ClientState::Connected).await;
                Ok(connected)
            }
            Err(OpenError::Stop(reason)) => Err(OpenError::Stop(reason)),
            Err(OpenError::Retry(delay)) => {
                tracing::debug!("waiting {} ms to retry connection", delay.as_millis());
                self.listener
                    .update_boxed(ClientState::WaitAfterFailedConnect(delay))
                    .await;
                Err(OpenError::Retry(delay))
            }
        }
    }

    async fn failed(
        &mut self,
        (addr, endpoint): (SocketAddr, Endpoint),
        err: RunError,
    ) -> Duration {
        tracing::warn!("connection to {addr} failed: {err}");
        let reconnect_delay = self.handler.disconnected(addr, endpoint.host_name());

        self.listener
            .update_boxed(ClientState::WaitAfterDisconnect(reconnect_delay))
            .await;

        if !reconnect_delay.is_zero() {
            tracing::debug!("waiting {reconnect_delay:?} to reconnect");
        }
        reconnect_delay
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Listener, NullListener};
    use crate::link::EndpointAddress;
    use crate::link::LinkErrorMode;
    use crate::master::session::task::MasterRunner;
    use crate::master::{MasterChannel, MasterChannelConfig, MasterConfig};
    use crate::tcp::{ClientConnectionHandler, PostConnectionHandler};
    use crate::util::lifecycle::StopReason;
    use crate::util::test_support::watchdog;
    use crate::util::test_support::NullHandler;
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

    /// Connect as `task` does when it opens, without the session around it
    async fn connect_task<S: RoleSession>(
        task: &mut ClientTask<S>,
    ) -> Result<Connected, OpenError> {
        connect_taking_messages(&mut task.session, &mut task.link).await
    }

    const CANNED: &str = "canned=";

    /// a hostname the test resolver answers with `addrs`, so a test controls the resolution without
    /// DNS. A `/` stands for each `:`, which a hostname can't have
    pub(crate) fn canned(addrs: &[SocketAddr]) -> String {
        let addrs: Vec<String> = addrs.iter().map(SocketAddr::to_string).collect();
        format!("{CANNED}{}", addrs.join(",").replace(':', "/"))
    }

    /// [`tokio::net::lookup_host`], except for a hostname from [`canned`]
    pub(crate) async fn lookup_host(
        (host, port): (&str, u16),
    ) -> std::io::Result<std::vec::IntoIter<SocketAddr>> {
        let addrs: Vec<SocketAddr> = match host.strip_prefix(CANNED) {
            Some(list) => list
                .replace('/', ":")
                .split(',')
                .filter(|x| !x.is_empty())
                .map(|x| x.parse().unwrap())
                .collect(),
            None => tokio::net::lookup_host((host, port)).await?.collect(),
        };
        Ok(addrs.into_iter())
    }

    /// an address the test connect never reaches, so only a timeout ends an attempt to it
    pub(crate) const BLACK_HOLE: SocketAddr = SocketAddr::new(
        std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1)),
        20000,
    );

    /// [`TcpSocket::connect`], except for [`BLACK_HOLE`]
    pub(super) async fn connect(socket: TcpSocket, addr: SocketAddr) -> std::io::Result<TcpStream> {
        if addr == BLACK_HOLE {
            std::future::pending().await
        } else {
            socket.connect(addr).await
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Event {
        Connecting(SocketAddr, Option<String>),
        ConnectFailed(SocketAddr, Option<String>),
        Connected(SocketAddr, Option<String>),
        Disconnected(SocketAddr, Option<String>),
        ResolutionFailed(String),
    }

    struct RecordingHandler {
        attempts: std::collections::VecDeque<ConnectionInfo>,
        events: UnboundedSender<Event>,
    }

    impl RecordingHandler {
        fn record(&self, event: Event) {
            drop(self.events.send(event));
        }
    }

    impl ClientConnectionHandler for RecordingHandler {
        fn endpoint_span_name(&self) -> String {
            "test".to_string()
        }

        fn disconnected(&mut self, addr: SocketAddr, hostname: Option<&str>) -> Duration {
            self.record(Event::Disconnected(addr, hostname.map(String::from)));
            Duration::from_secs(60)
        }

        fn next(&mut self) -> Result<ConnectionInfo, Duration> {
            // make each attempt once, then ask the task to sleep
            self.attempts.pop_front().ok_or(Duration::from_secs(60))
        }

        fn connecting(&mut self, addr: SocketAddr, hostname: Option<&str>) {
            self.record(Event::Connecting(addr, hostname.map(String::from)));
        }

        fn connect_failed(&mut self, addr: SocketAddr, hostname: Option<&str>) {
            self.record(Event::ConnectFailed(addr, hostname.map(String::from)));
        }

        fn connected(&mut self, addr: SocketAddr, hostname: Option<&str>) {
            self.record(Event::Connected(addr, hostname.map(String::from)));
        }

        fn resolution_failed(&mut self, hostname: &str) {
            self.record(Event::ResolutionFailed(hostname.to_string()));
        }
    }

    fn client_task(
        addr: SocketAddr,
        post_connection: PostConnectionHandler,
    ) -> (
        ClientTask<MasterRunner<NullHandler>>,
        UnboundedReceiver<Event>,
        MasterChannel<NullHandler>,
    ) {
        client_task_with(vec![ConnectionInfo::new(addr)], post_connection)
    }

    /// a task that makes the attempts once each
    fn client_task_with(
        attempts: Vec<ConnectionInfo>,
        post_connection: PostConnectionHandler,
    ) -> (
        ClientTask<MasterRunner<NullHandler>>,
        UnboundedReceiver<Event>,
        MasterChannel<NullHandler>,
    ) {
        client_task_listening(attempts, post_connection, NullListener)
    }

    /// a task that makes the attempts once each and reports its state to `listener`, with the
    /// channel that keeps it from shutting down
    fn client_task_listening<L: Listener<ClientState> + 'static>(
        attempts: Vec<ConnectionInfo>,
        post_connection: PostConnectionHandler,
        listener: L,
    ) -> (
        ClientTask<MasterRunner<NullHandler>>,
        UnboundedReceiver<Event>,
        MasterChannel<NullHandler>,
    ) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let handler = RecordingHandler {
            attempts: attempts.into(),
            events: tx,
        };
        let (session, channel) = master_session();
        let client = TcpClient {
            post_connection,
            ..TcpClient::with_handler(Box::new(handler)).listener(listener)
        };
        (ClientTask::new(session, client), rx, channel)
    }

    /// an enabled master session, with the channel that controls it and keeps it from shutting
    /// down
    fn master_session() -> (MasterRunner<NullHandler>, MasterChannel<NullHandler>) {
        let config =
            MasterChannelConfig::new(MasterConfig::new(EndpointAddress::try_new(1).unwrap()));
        let (channel, messages) = MasterChannel::create(&config);
        channel.enable();
        let task = MasterRunner::new(LinkErrorMode::Close, config, messages);
        (task, channel)
    }

    // catches a connection whose TCP_NODELAY ignores the client's setting
    #[tokio::test]
    async fn the_connection_gets_the_no_delay_of_its_client() {
        watchdog(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let endpoints = || crate::tcp::EndpointList::new(addr);
            for (client, expected) in [
                (TcpClient::new(endpoints()), true),
                (TcpClient::new(endpoints()).no_delay(false), false),
            ] {
                let (session, _channel) = master_session();
                let mut task = ClientTask::new(session, client);
                let phys = task.link.connect_socket(addr, None, None).await.unwrap();
                let PhysLayer::Tcp(stream) = &phys else {
                    panic!("not a TCP stream");
                };
                assert_eq!(stream.nodelay().unwrap(), expected);
            }
        })
        .await;
    }

    fn events(rx: &mut UnboundedReceiver<Event>) -> Vec<Event> {
        let mut events = Vec::new();
        while let Ok(x) = rx.try_recv() {
            events.push(x);
        }
        events
    }

    /// a port that refuses connections, reserved while the returned socket lives
    fn refusing_port() -> (TcpSocket, SocketAddr) {
        // a bound socket that never listens
        let reserved = TcpSocket::new_v4().unwrap();
        reserved.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = reserved.local_addr().unwrap();
        (reserved, addr)
    }

    /// the address and hostname of a successful connection
    fn connected_to(
        result: Result<Connected, OpenError>,
    ) -> Result<(SocketAddr, Option<String>), OpenError> {
        result.map(|x| (x.addr, x.endpoint.host_name().map(String::from)))
    }

    // catches a connect that only a shutdown cancels, so a disable would wait for an attempt
    // that may never end, and reporting a failed connect for one that a stop abandoned
    #[tokio::test(start_paused = true)]
    async fn a_shutdown_or_a_disable_during_a_connect_cancels_it_and_reports_no_failure() {
        for reason in [StopReason::Shutdown, StopReason::Disable] {
            watchdog(async move {
                let (mut task, mut rx, channel) =
                    client_task(BLACK_HOLE, PostConnectionHandler::Tcp);
                let stop = async {
                    tokio::task::yield_now().await;
                    match reason {
                        StopReason::Shutdown => channel.shutdown(),
                        StopReason::Disable => channel.disable(),
                    }
                };
                let (result, ()) = tokio::join!(connect_task(&mut task), stop);
                assert_eq!(result.err(), Some(OpenError::Stop(reason)));
                assert_eq!(events(&mut rx), [Event::Connecting(BLACK_HOLE, None)]);
            })
            .await;
        }
    }

    #[cfg(feature = "tls")]
    #[tokio::test]
    async fn failed_tls_handshake_notifies_connect_failed() {
        let config =
            crate::util::test_support::tls::client_config(crate::tcp::tls::MinTlsVersion::V1_2);

        // a server that closes the connection without answering the ClientHello
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            drop(socket);
        });

        let (mut task, mut rx, _channel) = client_task(addr, PostConnectionHandler::Tls(config));

        assert_eq!(
            connect_task(&mut task).await.err(),
            Some(OpenError::Retry(Duration::from_secs(60)))
        );
        server.await.unwrap();
        assert_eq!(
            events(&mut rx),
            [
                Event::Connecting(addr, None),
                Event::ConnectFailed(addr, None)
            ]
        );
    }

    fn hostname(host: &str, port: u16) -> ConnectionInfo {
        ConnectionInfo::new(Endpoint::new(host, port).unwrap())
    }

    #[tokio::test(start_paused = true)]
    async fn connect_timeout_moves_on_to_the_next_endpoint() {
        for (limit, expected) in [
            (Duration::ZERO, Period::MIN),
            (Duration::from_secs(3), Duration::from_secs(3)),
        ] {
            watchdog(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                let mut black_hole = ConnectionInfo::new(BLACK_HOLE);
                black_hole = black_hole.timeout(Period::saturating(limit));
                let attempts = vec![black_hole, ConnectionInfo::new(addr)];
                let (mut task, mut rx, _channel) =
                    client_task_with(attempts, PostConnectionHandler::Tcp);

                let start = tokio::time::Instant::now();
                assert_eq!(
                    connected_to(connect_task(&mut task).await),
                    Ok((addr, None))
                );
                assert_eq!(start.elapsed(), expected);
                assert_eq!(
                    events(&mut rx),
                    [
                        Event::Connecting(BLACK_HOLE, None),
                        Event::ConnectFailed(BLACK_HOLE, None),
                        Event::Connecting(addr, None),
                        Event::Connected(addr, None),
                    ]
                );
            })
            .await;
        }
    }

    #[tokio::test]
    async fn hostname_tries_each_resolved_address_in_order() {
        watchdog(async {
            let (_reserved, refused) = refusing_port();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let host = canned(&[refused, addr]);
            let (mut task, mut rx, _channel) =
                client_task_with(vec![hostname(&host, 20000)], PostConnectionHandler::Tcp);

            assert_eq!(
                connected_to(connect_task(&mut task).await),
                Ok((addr, Some(host.clone())))
            );
            let host = Some(host);
            assert_eq!(
                events(&mut rx),
                [
                    Event::Connecting(refused, host.clone()),
                    Event::ConnectFailed(refused, host.clone()),
                    Event::Connecting(addr, host.clone()),
                    Event::Connected(addr, host),
                ]
            );
        })
        .await;
    }

    /// A listener on 127.0.0.1, and a socket that reserves the same port on ::1 without
    /// listening, so no other listener can answer a connection to localhost on that port
    ///
    /// There is no reservation if the host has no IPv6 loopback, which localhost can't then reach.
    async fn localhost_listener() -> (tokio::net::TcpListener, Option<TcpSocket>) {
        for _ in 0..100 {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let Ok(reserved) = TcpSocket::new_v6() else {
                return (listener, None);
            };
            match reserved.bind((std::net::Ipv6Addr::LOCALHOST, port).into()) {
                Ok(()) => return (listener, Some(reserved)),
                // the port is taken on ::1, so pick another
                Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {}
                Err(_) => return (listener, None),
            }
        }
        panic!("no port was free on both loopback addresses");
    }

    // catches a name looked up without its port, and one that the handler gets with its port
    #[tokio::test]
    async fn localhost_reaches_a_loopback_listener() {
        watchdog(async {
            let (listener, _reserved) = localhost_listener().await;
            let addr = listener.local_addr().unwrap();
            let host = "localhost".to_string();
            let (mut task, mut rx, _channel) = client_task_with(
                vec![hostname(&host, addr.port())],
                PostConnectionHandler::Tcp,
            );

            let connected = connect_task(&mut task).await.unwrap();
            assert_eq!(connected.addr, addr);
            let peer = (connected.addr, connected.endpoint);
            task.link
                .failed(peer, RunError::Io(std::io::ErrorKind::UnexpectedEof.into()))
                .await;

            let host = Some(host);
            let events = events(&mut rx);
            // localhost may also resolve to ::1, which refuses the connection, and try it first
            let (events, last) = events
                .split_at_checked(events.len().saturating_sub(3))
                .unwrap();
            assert_eq!(
                last,
                [
                    Event::Connecting(addr, host.clone()),
                    Event::Connected(addr, host.clone()),
                    Event::Disconnected(addr, host.clone())
                ]
            );
            let (pairs, rest) = events.as_chunks::<2>();
            assert!(rest.is_empty(), "unexpected events {rest:?}");
            for pair in pairs {
                let [Event::Connecting(x, h1), Event::ConnectFailed(y, h2)] = pair else {
                    panic!("unexpected events {pair:?}");
                };
                assert_eq!((x, h1, h2), (y, &host, &host));
                assert_ne!(*x, addr);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn failed_resolution_notifies_resolution_failed() {
        watchdog(async {
            // with a NUL in the name, the lookup fails before any DNS query
            let (mut task, mut rx, _channel) =
                client_task_with(vec![hostname("nul\0", 20000)], PostConnectionHandler::Tcp);

            assert_eq!(
                connected_to(connect_task(&mut task).await),
                Err(OpenError::Retry(Duration::from_secs(60)))
            );
            assert_eq!(
                events(&mut rx),
                [Event::ResolutionFailed("nul\0".to_string())]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn hostname_with_no_addresses_fails_to_resolve_and_tries_the_next_endpoint() {
        watchdog(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let attempts = vec![hostname(&canned(&[]), 20000), ConnectionInfo::new(addr)];
            let (mut task, mut rx, _channel) =
                client_task_with(attempts, PostConnectionHandler::Tcp);

            assert_eq!(
                connected_to(connect_task(&mut task).await),
                Ok((addr, None))
            );
            assert_eq!(
                events(&mut rx),
                [
                    Event::ResolutionFailed(canned(&[])),
                    Event::Connecting(addr, None),
                    Event::Connected(addr, None)
                ]
            );
        })
        .await;
    }

    // catches a name reported as unresolved because none of its addresses accepted
    #[tokio::test]
    async fn hostname_whose_address_refuses_reports_only_the_failed_attempt() {
        watchdog(async {
            let (_reserved, refused) = refusing_port();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let host = canned(&[refused]);
            let attempts = vec![hostname(&host, 20000), ConnectionInfo::new(addr)];
            let (mut task, mut rx, _channel) =
                client_task_with(attempts, PostConnectionHandler::Tcp);

            assert_eq!(
                connected_to(connect_task(&mut task).await),
                Ok((addr, None))
            );
            assert_eq!(
                events(&mut rx),
                [
                    Event::Connecting(refused, Some(host.clone())),
                    Event::ConnectFailed(refused, Some(host)),
                    Event::Connecting(addr, None),
                    Event::Connected(addr, None)
                ]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn failed_local_bind_is_a_failed_attempt_and_tries_the_next_endpoint() {
        watchdog(async {
            // the reserved socket holds the local endpoint, so binding to it fails
            let (_reserved, local) = refusing_port();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let host = canned(&[addr]);
            let attempts = vec![
                hostname(&host, 20000).local_endpoint(local),
                ConnectionInfo::new(addr),
            ];
            let (mut task, mut rx, _channel) =
                client_task_with(attempts, PostConnectionHandler::Tcp);

            assert_eq!(
                connected_to(connect_task(&mut task).await),
                Ok((addr, None))
            );
            assert_eq!(
                events(&mut rx),
                [
                    Event::Connecting(addr, Some(host.clone())),
                    Event::ConnectFailed(addr, Some(host)),
                    Event::Connecting(addr, None),
                    Event::Connected(addr, None)
                ]
            );
        })
        .await;
    }

    // every 127.0.0.0/8 address is on the loopback interface on Linux, but not on all platforms
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn connects_from_the_local_endpoint() {
        watchdog(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let local = std::net::Ipv4Addr::new(127, 0, 0, 2);
            let mut info = ConnectionInfo::new(addr);
            info = info.local_endpoint((local, 0).into());
            let (mut task, mut rx, _channel) =
                client_task_with(vec![info], PostConnectionHandler::Tcp);

            assert_eq!(
                connected_to(connect_task(&mut task).await),
                Ok((addr, None))
            );
            let (_stream, peer) = listener.accept().await.unwrap();
            assert_eq!(peer.ip(), local);
            assert_eq!(
                events(&mut rx),
                [Event::Connecting(addr, None), Event::Connected(addr, None)]
            );
        })
        .await;
    }
}
