// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{Listener, Period};
use crate::link::EndpointAddress;
use crate::phys::PhysLayer;
use crate::session::connection::{run_connection, Connection, OpenError};
use crate::session::{RoleSession, SessionSettings};
use crate::tcp::no_delay::configure_no_delay;
use crate::tcp::{
    ClientConnectionHandler, ClientState, ConnectionInfo, EndpointInner, PostConnectionHandler,
    TcpClient,
};
use crate::util::deadline;
use crate::util::run_state::RunObserver;
use dnp3_core::driver::EndReason;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpSocket, TcpStream};

#[cfg(test)]
pub(crate) use tests::BLACK_HOLE;
#[cfg(test)]
use tests::{connect, lookup_host};
#[cfg(not(test))]
use tokio::net::lookup_host;

#[cfg(not(test))]
fn connect(
    socket: TcpSocket,
    addr: SocketAddr,
) -> impl Future<Output = std::io::Result<TcpStream>> {
    socket.connect(addr)
}

pub(crate) struct ClientTask<S: RoleSession> {
    session: S,
    link: ClientLink,
}

/// Everything about connecting that doesn't depend on the session, so it's compiled once
struct ClientLink {
    connect_handler: Box<dyn ClientConnectionHandler>,
    post_connection: PostConnectionHandler,
    no_delay: bool,
    listener: Box<dyn Listener<ClientState>>,
    /// The master address of the last successful open whose handler supplied one: it lasts until
    /// a later successful open supplies another
    master_address: Option<EndpointAddress>,
}

/// A connection the handler's endpoint accepted
struct Connected {
    phys: PhysLayer,
    addr: SocketAddr,
    hostname: Option<Arc<String>>,
}

impl<S: RoleSession> ClientTask<S> {
    /// A task running `session` over connections that `client` makes; the session already has the
    /// client's link error mode
    pub(crate) fn new(session: S, client: TcpClient) -> Self {
        Self {
            session,
            link: ClientLink {
                connect_handler: client.handler,
                post_connection: client.post_connection,
                no_delay: client.no_delay,
                listener: client.listener,
                master_address: None,
            },
        }
    }

    // an `async fn` would hold `self` twice: 1,112 more bytes for a master, 760 for an outstation
    pub(crate) fn run(mut self) -> impl Future<Output = ()> {
        async move {
            run_connection(&mut self).await;
            self.session.finish().await;
            self.link.listener.update(ClientState::Shutdown).get().await;
        }
    }
}

impl ClientLink {
    /// Connect to the first endpoint of the handler's that accepts, or fail with the delay the
    /// handler asks for once it has none left to try, or with a stop that `stop` observes once
    /// the handler has answered. Its caller cancels it for a stop requested during an attempt
    async fn connect_loop(&mut self, stop: &RunObserver) -> Result<Connected, OpenError> {
        loop {
            let next = self.connect_handler.next();
            // looked for once the handler has answered, before acting on its endpoint or its
            // delay: the handler can disable the channel itself, which is not a failed connect,
            // and can keep supplying endpoints that fail without waiting
            if let Some(reason) = stop.stop() {
                return Err(OpenError::Stop(reason));
            }
            let conn_info = next.map_err(OpenError::Retry)?;
            let master_address = conn_info.settings.master_address;
            if let Some((phys, addr, hostname)) = self.connect_to_endpoint(conn_info).await {
                self.connect_handler
                    .connected(addr, hostname.as_ref().map(|x| x.as_str()));
                self.master_address = master_address.or(self.master_address);
                return Ok(Connected {
                    phys,
                    addr,
                    hostname,
                });
            }
            // an attempt can fail without waiting, and this future is polled ahead of the
            // handles' queue: yielding lets the queue be read before the handler is asked again
            tokio::task::yield_now().await;
        }
    }

    async fn connect_to_endpoint(
        &mut self,
        info: ConnectionInfo,
    ) -> Option<(PhysLayer, SocketAddr, Option<Arc<String>>)> {
        let hostname = match info.endpoint.inner {
            EndpointInner::Address(addr) => {
                return self
                    .connect_to_addr(addr, info.timeout, info.local_endpoint, None)
                    .await
                    .map(|x| (x, addr, None))
            }
            EndpointInner::Hostname(hostname) => hostname,
        };
        let addrs = match resolve(hostname.as_str()).await {
            Ok(addrs) => addrs,
            Err(err) => {
                tracing::warn!("Unable to resolve: '{hostname}', err: {err}");
                self.connect_handler.resolution_failed(hostname.as_str());
                return None;
            }
        };
        for addr in addrs {
            let connected = self
                .connect_to_addr(
                    addr,
                    info.timeout,
                    info.local_endpoint,
                    Some(hostname.as_str()),
                )
                .await;
            if let Some(x) = connected {
                return Some((x, addr, Some(hostname.clone())));
            }
        }
        None
    }

    async fn connect_to_addr(
        &mut self,
        addr: SocketAddr,
        timeout: Option<Period>,
        local_endpoint: Option<SocketAddr>,
        hostname: Option<&str>,
    ) -> Option<PhysLayer> {
        match hostname {
            None => tracing::info!("connecting to {addr}"),
            Some(host) => tracing::info!("connecting to {addr} ({host})"),
        }
        self.connect_handler.connecting(addr, hostname);

        let phys = self.connect_socket(addr, timeout, local_endpoint).await;
        if phys.is_none() {
            self.connect_handler.connect_failed(addr, hostname);
        }
        phys
    }

    async fn connect_socket(
        &mut self,
        addr: SocketAddr,
        timeout: Option<Period>,
        local_endpoint: Option<SocketAddr>,
    ) -> Option<PhysLayer> {
        let socket = open_socket(addr, local_endpoint)?;
        let fut = connect(socket, addr);
        let result = match timeout {
            None => fut.await,
            Some(timeout) => match deadline::timeout(timeout, fut).await {
                Ok(x) => x,
                Err(_) => {
                    tracing::warn!("unable to connect to {addr} within timeout of {timeout}");
                    return None;
                }
            },
        };

        let stream = match result {
            Ok(x) => x,
            Err(err) => {
                tracing::warn!("failed to connect to {}: {}", addr, err);
                return None;
            }
        };

        configure_no_delay(self.no_delay, &stream);

        let phys = self.post_connection.post_connect(stream, &addr).await?;

        tracing::info!("connected to {}", addr);

        Some(phys)
    }
}

/// A socket to connect to `addr` with, bound to `local` if it's set. A failure is logged
fn open_socket(addr: SocketAddr, local: Option<SocketAddr>) -> Option<TcpSocket> {
    let result = if addr.is_ipv4() {
        TcpSocket::new_v4()
    } else {
        TcpSocket::new_v6()
    };
    let socket = match result {
        Ok(x) => x,
        Err(err) => {
            tracing::warn!("unable to create socket: {}", err);
            return None;
        }
    };
    if let Some(local) = local {
        if let Err(err) = socket.bind(local) {
            tracing::warn!("unable to bind socket to {}: {}", local, err);
            return None;
        }
    }
    Some(socket)
}

/// The addresses of `hostname`, at least one
async fn resolve(hostname: &str) -> std::io::Result<impl Iterator<Item = SocketAddr> + '_> {
    let mut addrs = lookup_host(hostname).await?.peekable();
    if addrs.peek().is_none() {
        return Err(std::io::Error::other("the name has no addresses"));
    }
    Ok(addrs)
}

impl<S: RoleSession> Connection for ClientTask<S> {
    type Role = S;
    type Peer = (SocketAddr, Option<Arc<String>>);

    fn session(&mut self) -> &mut S {
        &mut self.session
    }

    async fn disabled(&mut self) {
        self.link.listener.update(ClientState::Disabled).get().await;
    }

    async fn open(&mut self) -> Result<(PhysLayer, Self::Peer, SessionSettings), OpenError> {
        // the listener hears of the attempt and of its outcome outside the connect, which a stop
        // cancels
        self.link.connecting().await;
        let result = connect_taking_messages(&mut self.session, &mut self.link).await;
        let connected = self.link.opened(result).await?;
        let settings = SessionSettings {
            master_address: self.link.master_address,
        };
        Ok((
            connected.phys,
            (connected.addr, connected.hostname),
            settings,
        ))
    }

    async fn failed(&mut self, peer: Self::Peer, err: EndReason) -> Duration {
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
    link: &mut ClientLink,
) -> Result<Connected, OpenError> {
    let (run, offline) = session.offline();
    // a copy for the check after the handler answers
    let stop = run.clone();
    tokio::select! {
        biased;
        reason = run.stopped() => Err(OpenError::Stop(reason)),
        res = link.connect_loop(&stop) => res,
        shutdown = offline => Err(OpenError::Stop(shutdown.into())),
    }
}

impl ClientLink {
    async fn connecting(&mut self) {
        self.listener.update(ClientState::Connecting).get().await;
    }

    /// Tell the listener how an attempt to connect ended, unless a stop cancelled it
    async fn opened(
        &mut self,
        result: Result<Connected, OpenError>,
    ) -> Result<Connected, OpenError> {
        match result {
            Ok(connected) => {
                self.listener.update(ClientState::Connected).get().await;
                Ok(connected)
            }
            Err(OpenError::Stop(reason)) => Err(OpenError::Stop(reason)),
            Err(OpenError::Retry(delay)) => {
                tracing::info!("waiting {} ms to retry connection", delay.as_millis());
                self.listener
                    .update(ClientState::WaitAfterFailedConnect(delay))
                    .get()
                    .await;
                Err(OpenError::Retry(delay))
            }
        }
    }

    async fn failed(
        &mut self,
        (addr, hostname): (SocketAddr, Option<Arc<String>>),
        err: EndReason,
    ) -> Duration {
        tracing::warn!("connection to {addr} failed: {err}");
        let hostname = hostname.as_ref().map(|x| x.as_str());
        let reconnect_delay = self.connect_handler.disconnected(addr, hostname);

        self.listener
            .update(ClientState::WaitAfterDisconnect(reconnect_delay))
            .get()
            .await;

        if !reconnect_delay.is_zero() {
            tracing::warn!("waiting {reconnect_delay:?} to reconnect");
        }
        reconnect_delay
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;

    use super::*;
    use crate::app::NullListener;
    use crate::link::EndpointAddress;
    use crate::link::LinkErrorMode;
    use crate::master::session::task::MasterRunner;
    use crate::master::{MasterChannel, MasterChannelConfig, MasterConfig};
    use crate::tcp::Endpoint;
    use crate::util::lifecycle::StopReason;
    use crate::util::test_support::NullHandler;
    use crate::util::test_support::{longest_delay_from, poll_once, watchdog, Timeline};
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

    /// Connect as `task` does when it opens, without the session around it
    async fn connect_task<S: RoleSession>(
        task: &mut ClientTask<S>,
    ) -> Result<(PhysLayer, SocketAddr, Option<Arc<String>>), OpenError> {
        let connected = connect_taking_messages(&mut task.session, &mut task.link).await?;
        Ok((connected.phys, connected.addr, connected.hostname))
    }

    /// a hostname the test resolver answers with the addresses after the prefix, separated by
    /// commas, so a test controls the resolution without DNS
    const CANNED: &str = "canned:";

    /// [`tokio::net::lookup_host`], except for a hostname starting with [`CANNED`]
    pub(super) async fn lookup_host(host: &str) -> std::io::Result<std::vec::IntoIter<SocketAddr>> {
        let addrs: Vec<SocketAddr> = match host.strip_prefix(CANNED) {
            Some(list) => list
                .split(',')
                .filter(|x| !x.is_empty())
                .map(|x| x.parse().unwrap())
                .collect(),
            None => tokio::net::lookup_host(host).await?.collect(),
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

        fn disconnected(&mut self, _: SocketAddr, _: Option<&str>) -> Duration {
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
        client_task_with(
            vec![ConnectionInfo::new(Endpoint::address(addr))],
            post_connection,
        )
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
        client_task_listening(attempts, post_connection, NullListener::create())
    }

    /// a task that makes the attempts once each and reports its state to `listener`, with the
    /// channel that keeps it from shutting down
    fn client_task_listening(
        attempts: Vec<ConnectionInfo>,
        post_connection: PostConnectionHandler,
        listener: Box<dyn Listener<ClientState>>,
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
            let endpoints = || crate::tcp::EndpointList::new(addr.to_string());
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
        result: Result<(PhysLayer, SocketAddr, Option<Arc<String>>), OpenError>,
    ) -> Result<(SocketAddr, Option<String>), OpenError> {
        result.map(|(_, addr, hostname)| (addr, hostname.map(|x| x.to_string())))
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

    #[tokio::test]
    async fn refused_connection_notifies_connect_failed() {
        let (reserved, addr) = refusing_port();
        let (mut task, mut rx, _channel) = client_task(addr, PostConnectionHandler::Tcp);

        assert_eq!(
            connect_task(&mut task).await.err(),
            Some(OpenError::Retry(Duration::from_secs(60)))
        );
        assert_eq!(
            events(&mut rx),
            [
                Event::Connecting(addr, None),
                Event::ConnectFailed(addr, None)
            ]
        );
        drop(reserved);
    }

    #[tokio::test]
    async fn successful_connection_notifies_connected() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (mut task, mut rx, _channel) = client_task(addr, PostConnectionHandler::Tcp);

        assert_eq!(
            connect_task(&mut task).await.ok().map(|(_, x, _)| x),
            Some(addr)
        );
        assert_eq!(
            events(&mut rx),
            [Event::Connecting(addr, None), Event::Connected(addr, None)]
        );
    }

    #[cfg(feature = "tls")]
    #[tokio::test]
    async fn failed_tls_handshake_notifies_connect_failed() {
        let config =
            crate::util::test_support::tls::client_config(crate::tcp::tls::MinTlsVersion::V12);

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

    fn hostname(host: &str) -> ConnectionInfo {
        ConnectionInfo::new(Endpoint::hostname(host.to_string()))
    }

    #[tokio::test(start_paused = true)]
    async fn connect_timeout_moves_on_to_the_next_endpoint() {
        watchdog(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let mut black_hole = ConnectionInfo::new(Endpoint::address(BLACK_HOLE));
            black_hole = black_hole.timeout(Period::from_secs(3));
            let attempts = vec![black_hole, ConnectionInfo::new(Endpoint::address(addr))];
            let (mut task, mut rx, _channel) =
                client_task_with(attempts, PostConnectionHandler::Tcp);

            let start = tokio::time::Instant::now();
            assert_eq!(
                connected_to(connect_task(&mut task).await),
                Ok((addr, None))
            );
            assert_eq!(start.elapsed(), Duration::from_secs(3));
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

    /// Catches a zero connect timeout kept as zero, which gives up on an endpoint before its
    /// connect has started instead of after 1 ms
    #[tokio::test(start_paused = true)]
    async fn a_zero_connect_timeout_gives_up_after_one_millisecond() {
        watchdog(async {
            let black_hole = ConnectionInfo::new(Endpoint::address(BLACK_HOLE))
                .timeout(Period::saturating(Duration::ZERO));
            let (mut task, mut rx, _channel) =
                client_task_with(vec![black_hole], PostConnectionHandler::Tcp);

            let start = tokio::time::Instant::now();
            assert_eq!(
                connect_task(&mut task).await.err(),
                Some(OpenError::Retry(Duration::from_secs(60)))
            );
            assert_eq!(start.elapsed(), Period::MIN);
            assert_eq!(
                events(&mut rx),
                [
                    Event::Connecting(BLACK_HOLE, None),
                    Event::ConnectFailed(BLACK_HOLE, None),
                ]
            );
        })
        .await;
    }

    /// Catches a connect timeout added to the clock without the clamp the session's sleeps use:
    /// Tokio rounds a deadline up to its next millisecond without checking for overflow, so one
    /// within a millisecond of the latest instant panics when the timer starts.
    #[tokio::test(start_paused = true)]
    async fn a_connect_timeout_ending_just_before_the_latest_instant_does_not_panic() {
        watchdog(async {
            let (mut task, _rx, _channel) = client_task(BLACK_HOLE, PostConnectionHandler::Tcp);
            let limit = longest_delay_from(tokio::time::Instant::now())
                .saturating_sub(Duration::from_micros(500));

            let connect =
                task.link
                    .connect_socket(BLACK_HOLE, Some(Period::saturating(limit)), None);
            assert!(poll_once(pin!(connect)).is_pending());
        })
        .await;
    }

    #[tokio::test]
    async fn hostname_tries_each_resolved_address_in_order() {
        watchdog(async {
            let (_reserved, refused) = refusing_port();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let host = format!("{CANNED}{refused},{addr}");
            let (mut task, mut rx, _channel) =
                client_task_with(vec![hostname(&host)], PostConnectionHandler::Tcp);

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

    #[tokio::test]
    async fn localhost_reaches_a_loopback_listener() {
        watchdog(async {
            let (listener, _reserved) = localhost_listener().await;
            let addr = listener.local_addr().unwrap();
            let host = format!("localhost:{}", addr.port());
            let (mut task, mut rx, _channel) =
                client_task_with(vec![hostname(&host)], PostConnectionHandler::Tcp);

            assert_eq!(
                connected_to(connect_task(&mut task).await),
                Ok((addr, Some(host.clone())))
            );
            let host = Some(host);
            let events = events(&mut rx);
            // localhost may also resolve to ::1, which refuses the connection, and try it first
            let (events, last) = events
                .split_at_checked(events.len().saturating_sub(2))
                .unwrap();
            assert_eq!(
                last,
                [
                    Event::Connecting(addr, host.clone()),
                    Event::Connected(addr, host.clone())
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
            // without a port, the lookup fails before any DNS query
            let (mut task, mut rx, _channel) =
                client_task_with(vec![hostname("no-port")], PostConnectionHandler::Tcp);

            assert_eq!(
                connected_to(connect_task(&mut task).await),
                Err(OpenError::Retry(Duration::from_secs(60)))
            );
            assert_eq!(
                events(&mut rx),
                [Event::ResolutionFailed("no-port".to_string())]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn hostname_with_no_addresses_fails_to_resolve_and_tries_the_next_endpoint() {
        watchdog(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let attempts = vec![
                hostname(CANNED),
                ConnectionInfo::new(Endpoint::address(addr)),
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
                    Event::ResolutionFailed(CANNED.to_string()),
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
            let host = format!("{CANNED}{refused}");
            let attempts = vec![
                hostname(&host),
                ConnectionInfo::new(Endpoint::address(addr)),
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
            let host = format!("{CANNED}{addr}");
            let attempts = vec![
                hostname(&host).local_endpoint(local),
                ConnectionInfo::new(Endpoint::address(addr)),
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

    #[tokio::test]
    async fn failed_local_bind_waits_for_the_next_attempt() {
        watchdog(async {
            // the reserved socket holds the local endpoint, so binding to it fails
            let (_reserved, local) = refusing_port();
            let attempt = ConnectionInfo::new(Endpoint::address(BLACK_HOLE)).local_endpoint(local);
            let (states, mut timeline) = Timeline::new();
            let (mut task, mut rx, _channel) =
                client_task_listening(vec![attempt], PostConnectionHandler::Tcp, states);

            assert_eq!(
                task.open().await.err(),
                Some(OpenError::Retry(Duration::from_secs(60)))
            );
            timeline.expect_state(ClientState::Connecting).await;
            timeline
                .expect_state(ClientState::WaitAfterFailedConnect(Duration::from_secs(60)))
                .await;
            timeline.assert_quiet();
            assert_eq!(
                events(&mut rx),
                [
                    Event::Connecting(BLACK_HOLE, None),
                    Event::ConnectFailed(BLACK_HOLE, None)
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
            let mut info = ConnectionInfo::new(Endpoint::address(addr));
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
