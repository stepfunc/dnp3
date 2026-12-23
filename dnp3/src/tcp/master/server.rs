// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::num::NonZeroUsize;

use tokio::net::TcpListener;
use tokio::task::JoinError;
use tracing::Instrument;

use crate::app::{Period, Shutdown};
use crate::decode::PhysDecodeLevel;
use crate::link::LinkErrorMode;
use crate::master::session::task::MasterRunner;
use crate::master::{MasterApplication, MasterChannel, MasterChannelConfig};
use crate::phys::{PhysLayer, Socket};
use crate::session::wait_for_enabled;
use crate::tcp::accept::{Acceptor, Listen, ServerEvent};
use crate::tcp::task_pool::TaskPool;
use crate::tcp::{ServerHandle, TcpServer};
use crate::util::deadline;
use crate::util::shutdown::ShutdownListener;
use dnp3_core::driver::LinkIdentity;

/// Configuration that controls how the server performs remote link identification
#[derive(Copy, Clone, Debug)]
pub struct LinkIdConfig {
    max_tasks: NonZeroUsize,
    timeout: Period,
    decode_level: PhysDecodeLevel,
}

const DEFAULT_MAX_LINK_ID_TASKS: NonZeroUsize = NonZeroUsize::new(128).unwrap();

impl LinkIdConfig {
    const DEFAULT_TIMEOUT: Period = Period::from_secs(5);

    /// Initialize with default values:
    ///
    /// * max_tasks = 128
    /// * timeout = 5 seconds
    /// * decode_level = Nothing
    pub fn new() -> Self {
        Self {
            max_tasks: DEFAULT_MAX_LINK_ID_TASKS,
            timeout: Self::DEFAULT_TIMEOUT,
            decode_level: PhysDecodeLevel::Nothing,
        }
    }

    /// Set the maximum number of connections whose link identity the server reads at once
    ///
    /// When the limit is reached, the server closes each new connection it's asked to identify
    /// until a read finishes, and the outstation retries. A peer that sends nothing holds its place
    /// for the [`timeout`](Self::timeout): see [`ConnectionHandler::accept`].
    #[must_use]
    pub fn max_tasks(self, max_tasks: NonZeroUsize) -> Self {
        Self { max_tasks, ..self }
    }

    /// How long to wait for the header of the outstation's first link frame (default: 5 seconds)
    ///
    /// A connection that doesn't send one in time is closed.
    #[must_use]
    pub fn timeout(self, timeout: Period) -> Self {
        Self { timeout, ..self }
    }

    /// Set the decode level to use when reading the link header used for identification
    #[must_use]
    pub fn decode_level(self, decode_level: PhysDecodeLevel) -> Self {
        Self {
            decode_level,
            ..self
        }
    }
}

impl Default for LinkIdConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// A TCP server that accepts connections from outstations, each the channel of one master
///
/// What happens to each connection is up to a [`ConnectionHandler`]. TLS isn't supported.
#[derive(Debug)]
pub struct MasterServer {
    server: TcpServer,
    link_id_config: LinkIdConfig,
}

/// A bound [`MasterServer`], not yet accepting connections
#[must_use = "a MasterServerTask does nothing unless you call .run()"]
pub struct MasterServerTask {
    listener: TcpListener,
    no_delay: bool,
    link_id_config: LinkIdConfig,
    shutdown: ShutdownListener,
    span: tracing::Span,
}

impl std::fmt::Debug for MasterServerTask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasterServerTask")
            .field("listener", &self.listener)
            .field("no_delay", &self.no_delay)
            .field("link_id_config", &self.link_id_config)
            .finish_non_exhaustive()
    }
}

impl MasterServer {
    /// A server accepting on `server`, identifying outstations as `link_id_config` says
    pub fn new(server: TcpServer, link_id_config: LinkIdConfig) -> Self {
        Self {
            server,
            link_id_config,
        }
    }

    /// Bind the server, returning its handle and the task that accepts connections
    ///
    /// The handle reports the address bound, which tells a server bound to port 0 its port.
    /// Shutting it down, or dropping it, stops accepting; sessions already accepted keep running.
    pub async fn bind(self) -> std::io::Result<(ServerHandle, MasterServerTask)> {
        let no_delay = self.server.no_delay;
        let listener = self.server.bind().await?;
        let addr = listener.local_addr().ok();
        let span = match addr {
            Some(addr) => tracing::info_span!("master-tcp-server", addr = ?addr),
            None => tracing::info_span!("master-tcp-server"),
        };
        let (signal, shutdown) = crate::util::shutdown::shutdown_signal();
        let handle = ServerHandle { addr, signal };
        let task = MasterServerTask {
            listener,
            no_delay,
            link_id_config: self.link_id_config,
            shutdown,
            span,
        };
        Ok((handle, task))
    }
}

impl MasterServerTask {
    /// The future that accepts connections, passing each to `handler`, until the server's handle
    /// shuts it down or is dropped
    ///
    /// It waits for any handler call in progress before it ends, so the handler may receive one
    /// more session after a shutdown is requested. After it ends, the handler receives none.
    ///
    /// The future is `Send` when the handler and the futures of its methods are, so it can be
    /// spawned on a multi-threaded runtime.
    pub fn run<C: ConnectionHandler>(self, handler: C) -> impl Future<Output = Shutdown> {
        let span = self.span.clone();
        let task = self.into_accept_task(handler);
        async move {
            tracing::info!("accepting connections");
            let Err(shutdown) = task.run().await;
            tracing::info!("shutdown");
            shutdown
        }
        .instrument(span)
    }

    fn into_accept_task<C: ConnectionHandler>(self, handler: C) -> AcceptTask<C, TcpListener> {
        AcceptTask::new(
            self.listener,
            self.shutdown,
            self.link_id_config,
            self.no_delay,
            handler,
        )
    }
}

/// Error type indicating the connection should be rejected
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Reject;

/// How an accepted connection's master is configured, returned by a [`ConnectionHandler`]
#[derive(Copy, Clone, Debug)]
pub struct AcceptConfig {
    pub(crate) link_error_mode: LinkErrorMode,
    pub(crate) config: MasterChannelConfig,
}

impl AcceptConfig {
    /// A session with the master configured by `config`
    pub fn new(config: MasterChannelConfig) -> Self {
        Self {
            link_error_mode: LinkErrorMode::Close,
            config,
        }
    }

    /// What a malformed link frame does to the connection (default: [`LinkErrorMode::Close`])
    #[must_use]
    pub fn link_error_mode(self, value: LinkErrorMode) -> Self {
        Self {
            link_error_mode: value,
            ..self
        }
    }
}

/// Determines what action will be taken when a TCP connection is accepted from an outstation
#[derive(Copy, Clone, Debug)]
pub enum AcceptAction {
    /// Identify the outstation by the link header of the first frame it sends, within the
    /// [`LinkIdConfig::timeout`]
    ///
    /// That frame is usually an unsolicited response. An outstation built with this library sends
    /// one when it connects only if unsolicited responses are turned on, which they aren't by
    /// default.
    GetLinkIdentity,
    /// Accept the connection, providing configuration information needed to create a [`MasterChannel`]
    Accept(AcceptConfig),
}

/// Callbacks to user code that determine how a master acting as a TCP server processes connections
///
/// Each accepted connection gets a master of its own, whose associations have applications of type
/// [`Self::Application`]. The server hands it over as a channel and an [`AcceptedSession`]. Spawn
/// the session's [`run`](AcceptedSession::run) future first, then add associations through the
/// channel and enable it in a task of your own: the session processes those requests, so setup
/// awaited before it runs never completes.
///
/// The methods run on the server's accept loop, so a slow one delays other connections and the
/// server's shutdown. Return promptly, and put a time limit on anything [`accept`](Self::accept)
/// or [`accept_link_id`](Self::accept_link_id) awaits.
///
/// ```no_run
/// use std::net::SocketAddr;
///
/// use dnp3::link::EndpointAddress;
/// use dnp3::master::*;
/// use dnp3::tcp::*;
///
/// struct Meter;
///
/// impl ReadHandler for Meter {}
///
/// impl MasterApplication for Meter {
///     type RequestReader = NoReader;
///     type FileReader = NoReader;
/// }
///
/// struct Handler;
///
/// impl ConnectionHandler for Handler {
///     type Application = Meter;
///
///     async fn accept(&mut self, _addr: SocketAddr) -> Result<AcceptAction, Reject> {
///         let master = MasterConfig::new(EndpointAddress::try_new(1).unwrap());
///         Ok(AcceptAction::Accept(AcceptConfig::new(MasterChannelConfig::new(master))))
///     }
///
///     async fn accept_link_id(
///         &mut self,
///         _addr: SocketAddr,
///         _source: u16,
///         _destination: u16,
///     ) -> Result<AcceptConfig, Reject> {
///         Err(Reject)
///     }
///
///     fn start(
///         &mut self,
///         channel: MasterChannel<Meter>,
///         session: AcceptedSession<Meter>,
///         _addr: SocketAddr,
///     ) {
///         let session = tokio::spawn(session.run());
///         tokio::spawn(async move {
///             let address = EndpointAddress::try_new(1024).unwrap();
///             let config = AssociationConfig::default();
///             if let Ok(association) = channel.add_association(address, config, Meter).await {
///                 channel.enable();
///                 // the handle keeps the session running until its connection closes
///                 let _ = session.await;
///                 drop(association);
///             }
///         });
///     }
///
///     fn start_with_link_id(
///         &mut self,
///         _channel: MasterChannel<Meter>,
///         _session: AcceptedSession<Meter>,
///         _addr: SocketAddr,
///         _source: u16,
///         _destination: u16,
///     ) {
///     }
/// }
/// ```
pub trait ConnectionHandler {
    /// The application of each association of an accepted session's master
    type Application: MasterApplication;

    /// Filter the connection solely based on the remote address
    ///
    /// Rejecting here is the cheapest way to refuse a connection. On an untrusted network, reject
    /// addresses you don't expect: each connection that [`AcceptAction::GetLinkIdentity`] asks to
    /// identify holds one of [`LinkIdConfig::max_tasks`] places until its first frame arrives or
    /// it times out.
    fn accept(&mut self, addr: SocketAddr) -> impl Future<Output = Result<AcceptAction, Reject>>;

    /// Start a session accepted using only the socket address
    ///
    /// Spawn [`AcceptedSession::run`], then add associations through the channel and enable it,
    /// as the [trait's example](ConnectionHandler) shows. This runs on the server's accept loop,
    /// so return promptly and spawn anything that waits.
    fn start(
        &mut self,
        channel: MasterChannel<Self::Application>,
        session: AcceptedSession<Self::Application>,
        addr: SocketAddr,
    );

    /// Filter the connection based on the remote address and the link addresses it sent
    fn accept_link_id(
        &mut self,
        addr: SocketAddr,
        source: u16,
        destination: u16,
    ) -> impl Future<Output = Result<AcceptConfig, Reject>>;

    /// Start a session accepted using link identity information
    ///
    /// Like [`Self::start`]. Once it runs, the session answers the link header that identified it.
    fn start_with_link_id(
        &mut self,
        channel: MasterChannel<Self::Application>,
        session: AcceptedSession<Self::Application>,
        addr: SocketAddr,
        source: u16,
        destination: u16,
    );
}

/// The master of an accepted connection, not yet running
///
/// [`run`](Self::run) returns the future to spawn. Dropping it without running it closes the
/// connection, and requests made through its channel fail with [`Shutdown`].
#[must_use = "dropping the session closes the connection; spawn .run()"]
pub struct AcceptedSession<A: MasterApplication> {
    task: SessionTask<A>,
    span: tracing::Span,
}

impl<A: MasterApplication> std::fmt::Debug for AcceptedSession<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcceptedSession").finish_non_exhaustive()
    }
}

impl<A: MasterApplication> AcceptedSession<A> {
    /// The future that runs the session's master
    ///
    /// It runs the master once it's enabled, and ends when the connection closes, the master is
    /// disabled or shut down, or the channel and every handle made from it are dropped. Stopping
    /// the server doesn't end it.
    ///
    /// The future is `Send` when the application, its readers and the futures of their methods
    /// are.
    pub fn run(self) -> impl Future<Output = ()> {
        self.task.run().instrument(self.span)
    }
}

type LinkIdResult = std::io::Result<(PhysLayer, SocketAddr, LinkIdentity)>;

struct AcceptTask<C: ConnectionHandler, L: Listen> {
    conn_id: u64,
    link_id_config: LinkIdConfig,
    no_delay: bool,
    acceptor: Acceptor<L>,
    shutdown_listener: ShutdownListener,
    handler: C,
    link_id_tasks: TaskPool<LinkIdResult>,
}

impl<C: ConnectionHandler, L: Listen> AcceptTask<C, L> {
    fn new(
        listener: L,
        shutdown_listener: ShutdownListener,
        link_id_config: LinkIdConfig,
        no_delay: bool,
        handler: C,
    ) -> Self {
        Self {
            conn_id: 0,
            link_id_config,
            no_delay,
            acceptor: Acceptor::new(listener),
            shutdown_listener,
            handler,
            link_id_tasks: TaskPool::new(link_id_config.max_tasks, "max_tasks"),
        }
    }

    // an `async fn` would hold `self` twice: 224 more bytes with the tests' `Handler`, 168 with
    // `AcceptAll`
    fn run(mut self) -> impl Future<Output = Result<!, Shutdown>> {
        async move {
            loop {
                let event = self.next_event().await?;
                self.process_event(event).await;
            }
        }
    }

    async fn process_event(&mut self, event: ServerEvent<L::Stream, LinkIdResult>) {
        match event {
            ServerEvent::Accepted(stream, addr) => {
                tracing::info!("accepted connection from {addr:?}");
                self.handle_accept(stream, addr).await;
            }
            ServerEvent::Completed(res) => self.handle_link_id_result(res).await,
        }
    }

    async fn handle_link_id_result(&mut self, res: Result<LinkIdResult, JoinError>) {
        match flatten(res) {
            Ok((phys, addr, id)) => self.handle_link_identity(phys, addr, id).await,
            Err(err) => {
                tracing::warn!("unable to identify remote link: {err}");
            }
        }
    }

    fn next_conn_id(&mut self) -> u64 {
        let ret = self.conn_id;
        self.conn_id = self.conn_id.wrapping_add(1);
        ret
    }

    async fn next_event(&mut self) -> Result<ServerEvent<L::Stream, LinkIdResult>, Shutdown> {
        self.acceptor
            .next_event(
                &mut self.shutdown_listener,
                &mut self.link_id_tasks,
                self.no_delay,
            )
            .await
    }

    async fn handle_link_identity(
        &mut self,
        phys: PhysLayer,
        addr: SocketAddr,
        identity: LinkIdentity,
    ) {
        match self
            .handler
            .accept_link_id(addr, identity.source(), identity.destination())
            .await
        {
            Ok(x) => self.start_session(phys, addr, x, Some(identity)),
            Err(Reject) => {
                tracing::warn!(
                    "Dropping connection from {addr:?} with source = {} and destination = {}",
                    identity.source(),
                    identity.destination()
                );
            }
        }
    }

    async fn handle_accept(&mut self, stream: L::Stream, addr: SocketAddr) {
        let phys = stream.into_phys();

        match self.handler.accept(addr).await {
            Err(Reject) => {
                tracing::info!("rejected connection from {addr}");
            }
            Ok(AcceptAction::Accept(x)) => self.start_session(phys, addr, x, None),
            Ok(AcceptAction::GetLinkIdentity) => {
                let finished =
                    spawn_identify_link(&mut self.link_id_tasks, &self.link_id_config, phys, addr);
                // an identification that finished while the handler decided made room
                if let Some(res) = finished {
                    self.handle_link_id_result(res).await;
                }
            }
        }
    }

    /// Hand the session, disabled, and the channel that controls it to the handler, with the
    /// link identity, if the connection was identified
    fn start_session(
        &mut self,
        phys: PhysLayer,
        addr: SocketAddr,
        accept: AcceptConfig,
        link_id: Option<LinkIdentity>,
    ) {
        let conn_id = self.next_conn_id();
        // the session takes the identity, so its addresses are read first
        let addresses = link_id.as_ref().map(|id| (id.source(), id.destination()));
        let (session, channel) = AcceptedSession::create(phys, addr, conn_id, accept, link_id);
        match addresses {
            Some((source, destination)) => {
                self.handler
                    .start_with_link_id(channel, session, addr, source, destination)
            }
            None => self.handler.start(channel, session, addr),
        }
    }
}

impl<A: MasterApplication> AcceptedSession<A> {
    /// The session, disabled, which starts with the link `identity` of its connection, if any,
    /// and the channel that controls it
    fn create(
        phys: PhysLayer,
        addr: SocketAddr,
        conn_id: u64,
        accept: AcceptConfig,
        identity: Option<LinkIdentity>,
    ) -> (Self, MasterChannel<A>) {
        let (task, channel) = SessionTask::create(phys, accept, identity);
        let span = tracing::info_span!("master-session", remote = ?addr, conn = conn_id);
        (Self { task, span }, channel)
    }
}

/// The master of one accepted connection
struct SessionTask<A: MasterApplication> {
    phys: PhysLayer,
    session: MasterRunner<A>,
    /// the link identity of the connection, whose header the session processes first
    identity: Option<LinkIdentity>,
}

impl<A: MasterApplication> SessionTask<A> {
    fn create(
        phys: PhysLayer,
        accept: AcceptConfig,
        identity: Option<LinkIdentity>,
    ) -> (Self, MasterChannel<A>) {
        let (channel, rx) = MasterChannel::create(&accept.config);
        let task = MasterRunner::new(accept.link_error_mode, accept.config, rx);
        let task = Self {
            phys,
            session: task,
            identity,
        };
        (task, channel)
    }

    /// Wait to be enabled, processing the channel's requests meanwhile, so associations can be
    /// added before it is, then run the session until it's shut down, disabled or the link fails,
    /// and end it for good
    // an `async fn` would hold `self` twice: 1,136 more bytes
    fn run(mut self) -> impl Future<Output = ()> {
        async move {
            if wait_for_enabled(&mut self.session).await.is_ok() {
                tracing::info!("communication enabled");
                let err = self.session.run(self.phys, self.identity).await;
                tracing::info!("closing: {err}");
            } else {
                drop(self.phys);
            }
            self.session.finish().await;
        }
    }
}

/// The length of the link header that identifies a connection
const LINK_HEADER_LENGTH: usize = 10;

type HeaderBytes = [u8; LINK_HEADER_LENGTH];

/// Spawn a task to identify the remote link layer, or close the connection if the pool is full,
/// outside the generic `AcceptTask`, which would otherwise compile it again for each handler.
/// Returns the result of a finished identification joined to make room, if any.
fn spawn_identify_link(
    tasks: &mut TaskPool<LinkIdResult>,
    config: &LinkIdConfig,
    phys: PhysLayer,
    addr: SocketAddr,
) -> Option<Result<LinkIdResult, JoinError>> {
    tasks.try_spawn(
        addr,
        identify_link(phys, config.decode_level, addr, config.timeout),
    )
}

/// A task that panicked or was cancelled is a failure to identify the link
fn flatten(res: Result<LinkIdResult, JoinError>) -> LinkIdResult {
    res.unwrap_or_else(|err| Err(std::io::Error::other(err)))
}

async fn identify_link(
    mut phys: PhysLayer,
    link_id_decode_level: PhysDecodeLevel,
    addr: SocketAddr,
    timeout: Period,
) -> LinkIdResult {
    let result = identify_or_timeout(&mut phys, link_id_decode_level, timeout).await;
    result.map(|x| (phys, addr, x))
}

async fn identify_or_timeout(
    layer: &mut PhysLayer,
    decode_level: PhysDecodeLevel,
    timeout: Period,
) -> std::io::Result<LinkIdentity> {
    match deadline::timeout(timeout, read_link_identity(layer, decode_level)).await {
        Ok(Ok(id)) => Ok(id),
        Ok(Err(err)) => Err(std::io::Error::other(err)),
        Err(_) => Err(std::io::Error::other("No link header within timeout")),
    }
}

async fn read_link_identity(
    layer: &mut PhysLayer,
    decode_level: PhysDecodeLevel,
) -> std::io::Result<LinkIdentity> {
    async fn read_header(
        layer: &mut PhysLayer,
        decode_level: PhysDecodeLevel,
    ) -> std::io::Result<HeaderBytes> {
        let mut header = [0; LINK_HEADER_LENGTH];
        let mut count = 0;
        loop {
            let remaining = header
                .get_mut(count..)
                .ok_or_else(|| std::io::Error::other("link header overrun"))?;
            let (num, _) = layer.read(remaining, decode_level).await?;
            count = count.saturating_add(num);
            if count == LINK_HEADER_LENGTH {
                return Ok(header);
            }
        }
    }

    let header = read_header(layer, decode_level).await?;
    LinkIdentity::from_header(&header)
        .map_err(|err| std::io::Error::new(ErrorKind::InvalidData, err.to_string()))
}

#[cfg(test)]
mod tests {
    use std::assert_matches;
    use std::mem::DropGuard;
    use std::pin::pin;
    use std::sync::Mutex;
    use std::time::Duration;

    use super::*;
    use crate::app::Shutdown;
    use crate::link::EndpointAddress;
    use crate::master::messages::RequestMsg;
    use crate::master::promise::Promise;
    use crate::master::tests::harness::call_task;
    use crate::master::tests::harness::link::{fragment, request_segment, MASTER, OUTSTATION};
    use crate::master::{AssociationError, PollErrorKind, TaskErrorKind};
    use crate::tcp::accept::test_util::{
        assert_closed, expect_attempt_gaps, Fault, FaultyListener, LOOPBACK, RESET, UNKNOWN,
    };
    use crate::tcp::accept::ACCEPT_ERROR_DELAY;
    use crate::util::test_support::{
        link_frame, longest_delay_from, null, poll_once, quiet, sees_close, watchdog, NullHandler,
        MASTER_REPLY, NULL_UNSOLICITED_HEADER, OUTSTATION_REQUEST,
    };

    /// a frame without data from outstation 1024 to master 1, or the other way, with `control`
    fn header_only(from_master: bool, control: u8) -> Vec<u8> {
        let (dir, destination, source) = if from_master {
            (0x80, OUTSTATION, MASTER)
        } else {
            (0, MASTER, OUTSTATION)
        };
        link_frame(dir | control, destination, source, &[])
    }

    /// the outstation resets the link, which the master acknowledges
    fn reset_link_from_outstation() -> Vec<u8> {
        header_only(false, 0x40)
    }

    fn ack_from_master() -> Vec<u8> {
        header_only(true, 0x00)
    }

    /// a frame carrying a null unsolicited response with sequence 0 and CON
    fn null_unsolicited_with_con() -> Vec<u8> {
        fragment(OUTSTATION, &[0xF0, 0x82, 0x00, 0x00])
    }

    /// the master's confirm of [`null_unsolicited_with_con`], its first frame
    fn unsolicited_confirm() -> Vec<u8> {
        request_segment(OUTSTATION, true, true, 0, &[0xD0, 0x00])
    }
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::mpsc;
    use tokio::time::Instant;

    #[derive(Debug, PartialEq)]
    enum Event {
        Accept,
        AcceptLinkId(u16, u16),
        Start,
        StartWithLinkId(u16, u16),
    }

    struct Handler {
        identify: bool,
        /// a peer address that `accept` accepts directly even when `identify` is set
        direct: Option<std::net::IpAddr>,
        /// how long `accept` takes to decide
        accept_delay: Duration,
        /// reject the connection at the last decision: `accept` if not identifying, otherwise
        /// `accept_link_id`
        reject: bool,
        /// spawn each session it starts, or drop it without running it
        run: bool,
        events: mpsc::UnboundedSender<Event>,
        channels: mpsc::UnboundedSender<MasterChannel<NullHandler>>,
    }

    impl Handler {
        fn hand_over(
            &mut self,
            channel: MasterChannel<NullHandler>,
            session: AcceptedSession<NullHandler>,
        ) {
            if self.run {
                tokio::spawn(session.run());
            }
            self.channels.send(channel).unwrap();
        }
    }

    fn accept_config() -> AcceptConfig {
        AcceptConfig::new(MasterChannelConfig::new(crate::master::MasterConfig::new(
            EndpointAddress::try_new(1).unwrap(),
        )))
    }

    impl ConnectionHandler for Handler {
        type Application = NullHandler;

        async fn accept(&mut self, addr: SocketAddr) -> Result<AcceptAction, Reject> {
            self.events.send(Event::Accept).unwrap();
            tokio::time::sleep(self.accept_delay).await;
            if self.identify && self.direct != Some(addr.ip()) {
                Ok(AcceptAction::GetLinkIdentity)
            } else if self.reject {
                Err(Reject)
            } else {
                Ok(AcceptAction::Accept(accept_config()))
            }
        }

        fn start(
            &mut self,
            channel: MasterChannel<NullHandler>,
            session: AcceptedSession<NullHandler>,
            _: SocketAddr,
        ) {
            self.events.send(Event::Start).unwrap();
            self.hand_over(channel, session);
        }

        async fn accept_link_id(
            &mut self,
            _: SocketAddr,
            source: u16,
            destination: u16,
        ) -> Result<AcceptConfig, Reject> {
            self.events
                .send(Event::AcceptLinkId(source, destination))
                .unwrap();
            if self.reject {
                Err(Reject)
            } else {
                Ok(accept_config())
            }
        }

        fn start_with_link_id(
            &mut self,
            channel: MasterChannel<NullHandler>,
            session: AcceptedSession<NullHandler>,
            _: SocketAddr,
            source: u16,
            destination: u16,
        ) {
            self.events
                .send(Event::StartWithLinkId(source, destination))
                .unwrap();
            self.hand_over(channel, session);
        }
    }

    /// Accepts every connection without identifying it, and drops each session it starts
    struct AcceptAll;

    impl ConnectionHandler for AcceptAll {
        type Application = NullHandler;

        async fn accept(&mut self, _: SocketAddr) -> Result<AcceptAction, Reject> {
            Ok(AcceptAction::Accept(accept_config()))
        }

        fn start(
            &mut self,
            _: MasterChannel<NullHandler>,
            _: AcceptedSession<NullHandler>,
            _: SocketAddr,
        ) {
        }

        async fn accept_link_id(
            &mut self,
            _: SocketAddr,
            _: u16,
            _: u16,
        ) -> Result<AcceptConfig, Reject> {
            Err(Reject)
        }

        fn start_with_link_id(
            &mut self,
            _: MasterChannel<NullHandler>,
            _: AcceptedSession<NullHandler>,
            _: SocketAddr,
            _: u16,
            _: u16,
        ) {
        }
    }

    /// Bind `server`, connect to it, and return the stream its accept task accepts, with the
    /// connection and the server's handle
    async fn accept_one(server: TcpServer) -> (TcpStream, TcpStream, ServerHandle) {
        let (handle, task) = MasterServer::new(server, LinkIdConfig::new())
            .bind()
            .await
            .unwrap();
        let mut task = task.into_accept_task(AcceptAll);
        let stream = TcpStream::connect(handle.local_addr().unwrap())
            .await
            .unwrap();
        match task.next_event().await {
            Ok(ServerEvent::Accepted(accepted, _)) => (accepted, stream, handle),
            _ => panic!("no connection accepted"),
        }
    }

    // catches an accepted connection whose TCP_NODELAY ignores the server's setting
    #[tokio::test]
    async fn accepted_connections_get_the_no_delay_of_their_server() {
        watchdog(async {
            let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
            let (accepted, _stream, _server) = accept_one(TcpServer::new(addr)).await;
            assert!(accepted.nodelay().unwrap());
            let (accepted, _stream, _server) =
                accept_one(TcpServer::new(addr).no_delay(false)).await;
            assert!(!accepted.nodelay().unwrap());
        })
        .await;
    }

    // catches a server that opens a socket of its own instead of the listener it was given
    #[tokio::test]
    async fn a_server_from_a_listener_accepts_on_it() {
        watchdog(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let (_accepted, stream, server) = accept_one(TcpServer::from_listener(listener)).await;
            assert_eq!(server.local_addr(), Some(addr));
            assert_eq!(stream.peer_addr().unwrap(), addr);
        })
        .await;
    }

    // catches a bind error that is swallowed instead of returned
    #[tokio::test]
    async fn binding_an_address_in_use_fails() {
        watchdog(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let server = TcpServer::new(listener.local_addr().unwrap());
            let err = MasterServer::new(server, LinkIdConfig::new())
                .bind()
                .await
                .unwrap_err();
            assert_eq!(err.kind(), ErrorKind::AddrInUse);
        })
        .await;
    }

    /// A class 0 READ's result on a session accepted with `parse_zero_length_strings` set to
    /// `parse`, answered with a zero-length octet string
    async fn read_zero_length_string(parse: bool) -> Result<(), crate::master::TaskError> {
        let (io, mut io_handle) = sfio_tokio_mock_io::mock();
        let master = crate::master::MasterConfig::new(EndpointAddress::try_new(1).unwrap())
            .parse_zero_length_strings(parse);
        let accept = AcceptConfig::new(MasterChannelConfig::new(master));
        let addr = "127.0.0.1:20000".parse().unwrap();
        let (session, channel) =
            AcceptedSession::<NullHandler>::create(PhysLayer::mock(io), addr, 0, accept, None);
        tokio::spawn(session.run());

        let association = channel
            .add_association(EndpointAddress::try_new(1024).unwrap(), quiet(), null())
            .await
            .unwrap();
        channel.enable();
        let read = tokio::spawn(async move {
            let request =
                crate::master::ReadRequest::new().add_classes(crate::master::Classes::class0());
            association.read(request).await
        });
        assert_matches!(
            io_handle.next_event().await,
            sfio_tokio_mock_io::Event::Write(_)
        );

        // a response with sequence 0, holding g110v0 with indexes 0 to 0
        let response = [0xC0, 0x81, 0x00, 0x00, 110, 0, 0x00, 0, 0];
        io_handle.read(&fragment(OUTSTATION, &response));
        read.await.unwrap()
    }

    // catches an accepted session that parses as the process-wide setting says instead of as its
    // accept config does. Which parse error fails the read is the core's to check
    #[tokio::test]
    async fn an_accepted_session_parses_zero_length_strings_as_its_config_says() {
        watchdog(async {
            assert_eq!(read_zero_length_string(true).await, Ok(()));
            assert_eq!(
                read_zero_length_string(false)
                    .await
                    .map_err(|err| err.kind()),
                Err(TaskErrorKind::BadResponse)
            );
        })
        .await;
    }

    struct Fixture {
        _server: ServerHandle,
        stream: TcpStream,
        events: mpsc::UnboundedReceiver<Event>,
        channels: mpsc::UnboundedReceiver<MasterChannel<NullHandler>>,
        channel: Option<MasterChannel<NullHandler>>,
        association: Option<crate::master::AssociationHandle<NullHandler>>,
    }

    impl Fixture {
        async fn new(identify: bool) -> Self {
            Self::spawn(identify, false).await
        }

        async fn spawn(identify: bool, reject: bool) -> Self {
            let (events_tx, events) = mpsc::unbounded_channel();
            let (channels_tx, channels) = mpsc::unbounded_channel();
            let handler = Handler {
                identify,
                direct: None,
                accept_delay: Duration::ZERO,
                reject,
                run: true,
                events: events_tx,
                channels: channels_tx,
            };
            let (server, task) = MasterServer::new(
                TcpServer::new("127.0.0.1:0".parse().unwrap()),
                LinkIdConfig::new(),
            )
            .bind()
            .await
            .unwrap();
            tokio::spawn(task.run(handler));
            let stream = TcpStream::connect(server.local_addr().unwrap())
                .await
                .unwrap();
            Self {
                _server: server,
                stream,
                events,
                channels,
                channel: None,
                association: None,
            }
        }

        async fn expect_event(&mut self, expected: Event) {
            let event = tokio::time::timeout(Duration::from_secs(5), self.events.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(event, expected);
        }

        async fn enable_channel(&mut self) {
            let channel = tokio::time::timeout(Duration::from_secs(5), self.channels.recv())
                .await
                .unwrap()
                .unwrap();
            channel.enable();
            self.channel = Some(channel);
        }

        async fn expect_bytes(&mut self, expected: &[u8]) {
            let mut buffer = vec![0; expected.len()];
            tokio::time::timeout(Duration::from_secs(5), self.stream.read_exact(&mut buffer))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(buffer, expected);
        }

        /// enable the channel once the server hands it over, with an association with the
        /// outstation that sends no startup requests
        async fn enable_channel_with_association(&mut self) {
            let channel = tokio::time::timeout(Duration::from_secs(5), self.channels.recv())
                .await
                .unwrap()
                .unwrap();
            let association = channel
                .add_association(EndpointAddress::try_new(1024).unwrap(), quiet(), null())
                .await
                .unwrap();
            self.association = Some(association);
            channel.enable();
            self.channel = Some(channel);
        }

        /// the master writes nothing more for a while
        async fn expect_nothing_more(&mut self) {
            let mut byte = [0; 1];
            let read =
                tokio::time::timeout(Duration::from_millis(100), self.stream.read(&mut byte)).await;
            assert!(read.is_err(), "unexpected {read:?}");
        }

        /// the server closes the connection without reporting a link identity
        async fn expect_closed_without_identity(&mut self) {
            let mut buffer = [0; 1];
            let closed = async {
                tokio::select! {
                    Some(event) = self.events.recv() => panic!("unexpected event: {event:?}"),
                    res = self.stream.read(&mut buffer) => res.unwrap(),
                }
            };
            let count = tokio::time::timeout(Duration::from_secs(5), closed)
                .await
                .unwrap();
            assert_eq!(count, 0);
            assert_eq!(
                self.events.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            );
        }
    }

    #[tokio::test]
    async fn accepted_session_starts_without_link_identity() {
        let mut fixture = Fixture::new(false).await;
        fixture.expect_event(Event::Accept).await;
        fixture.expect_event(Event::Start).await;
        fixture.enable_channel().await;
        fixture.stream.write_all(&OUTSTATION_REQUEST).await.unwrap();
        fixture.expect_bytes(&MASTER_REPLY).await;
    }

    #[tokio::test]
    async fn identified_session_is_seeded_with_the_identifying_header() {
        let mut fixture = Fixture::new(true).await;
        fixture.expect_event(Event::Accept).await;
        fixture.stream.write_all(&OUTSTATION_REQUEST).await.unwrap();
        fixture.expect_event(Event::AcceptLinkId(1024, 1)).await;
        fixture.expect_event(Event::StartWithLinkId(1024, 1)).await;
        fixture.enable_channel().await;
        // the session answers the header that was read to identify it
        fixture.expect_bytes(&MASTER_REPLY).await;
    }

    // catches a session that answers the identifying header again with the next frame, answers
    // the next frame, already on the socket when the session starts, ahead of it, or loses it
    #[tokio::test]
    async fn the_identifying_header_is_answered_once_before_the_frame_that_follows_it() {
        let mut fixture = Fixture::new(true).await;
        fixture.expect_event(Event::Accept).await;
        // the header and, in the same write, a reset of the link, which the master answers with
        // an ACK. The identifier reads only the header, so the reset waits on the socket
        let frames = [OUTSTATION_REQUEST.as_slice(), &reset_link_from_outstation()].concat();
        fixture.stream.write_all(&frames).await.unwrap();
        fixture.expect_event(Event::AcceptLinkId(1024, 1)).await;
        fixture.expect_event(Event::StartWithLinkId(1024, 1)).await;
        fixture.enable_channel().await;
        fixture
            .expect_bytes(&[MASTER_REPLY.as_slice(), &ack_from_master()].concat())
            .await;
        fixture.expect_nothing_more().await;
    }

    // catches a session that handles the identifying header as a frame on its own, or drops it:
    // the header of a data frame whose body the session reads after it. The frame carries a
    // null unsolicited response with CON, which the master confirms
    #[tokio::test]
    async fn a_session_reads_the_body_of_the_frame_whose_header_identified_it() {
        let mut fixture = Fixture::new(true).await;
        fixture.expect_event(Event::Accept).await;
        let frame = null_unsolicited_with_con();
        let (header, body) = frame
            .split_at_checked(NULL_UNSOLICITED_HEADER.len())
            .unwrap();
        assert_eq!(header, NULL_UNSOLICITED_HEADER);
        fixture.stream.write_all(header).await.unwrap();
        fixture.expect_event(Event::AcceptLinkId(1024, 1)).await;
        fixture.expect_event(Event::StartWithLinkId(1024, 1)).await;
        fixture.stream.write_all(body).await.unwrap();
        fixture.enable_channel_with_association().await;
        fixture.expect_bytes(&unsolicited_confirm()).await;
    }

    #[tokio::test]
    async fn a_malformed_header_is_not_identified() {
        let mut header = OUTSTATION_REQUEST;
        header[9] ^= 0xFF;
        let mut fixture = Fixture::new(true).await;
        fixture.expect_event(Event::Accept).await;
        fixture.stream.write_all(&header).await.unwrap();
        fixture.expect_closed_without_identity().await;
    }

    /// identifies the link on a pipe while the peer writes `parts`, pausing after each one, then
    /// closes its end
    async fn identify_from(parts: &[&[u8]]) -> (std::io::Result<LinkIdentity>, PhysLayer) {
        let (mut peer, stream) = tokio::io::duplex(64);
        let mut phys = PhysLayer::duplex(stream);
        let write = async move {
            for part in parts {
                peer.write_all(part).await.unwrap();
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let ((), result) = tokio::join!(
            write,
            read_link_identity(&mut phys, PhysDecodeLevel::Nothing)
        );
        (result, phys)
    }

    /// The source and destination an identity holds, the fields the server reads from it
    fn addresses(identity: LinkIdentity) -> (u16, u16) {
        (identity.source(), identity.destination())
    }

    #[tokio::test(start_paused = true)]
    async fn a_header_split_across_reads_is_identified_like_one_read() {
        watchdog(async {
            let (whole, _) = identify_from(&[&OUTSTATION_REQUEST]).await;
            let (split, _) =
                identify_from(&[&OUTSTATION_REQUEST[..4], &OUTSTATION_REQUEST[4..]]).await;
            let whole = addresses(whole.unwrap());
            assert_eq!(whole, (1024, 1));
            assert_eq!(addresses(split.unwrap()), whole);
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_closing_mid_header_is_not_identified() {
        watchdog(async {
            let (result, _) = identify_from(&[&OUTSTATION_REQUEST[..4]]).await;
            assert_eq!(result.unwrap_err().kind(), ErrorKind::UnexpectedEof);
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn bytes_after_the_header_are_left_for_the_session() {
        watchdog(async {
            let trailing = [0xAA, 0xBB, 0xCC];
            let (result, mut phys) =
                identify_from(&[&[OUTSTATION_REQUEST.as_slice(), &trailing].concat()]).await;
            assert_eq!(addresses(result.unwrap()), (1024, 1));
            let mut buffer = [0; 16];
            let (count, _) = phys
                .read(&mut buffer, PhysDecodeLevel::Nothing)
                .await
                .unwrap();
            assert_eq!(buffer.get(..count), Some(trailing.as_slice()));
        })
        .await;
    }

    #[tokio::test]
    async fn rejected_connections_start_no_session() {
        // rejected by `accept`
        let mut fixture = Fixture::spawn(false, true).await;
        fixture.expect_event(Event::Accept).await;
        fixture.expect_closed_without_identity().await;
        assert_eq!(
            fixture.channels.try_recv().unwrap_err(),
            mpsc::error::TryRecvError::Empty
        );

        // rejected by `accept_link_id`
        let mut fixture = Fixture::spawn(true, true).await;
        fixture.expect_event(Event::Accept).await;
        fixture.stream.write_all(&OUTSTATION_REQUEST).await.unwrap();
        fixture.expect_event(Event::AcceptLinkId(1024, 1)).await;
        fixture.expect_closed_without_identity().await;
        assert_eq!(
            fixture.channels.try_recv().unwrap_err(),
            mpsc::error::TryRecvError::Empty
        );
    }

    struct FaultyServer {
        handle: ServerHandle,
        task: tokio::task::JoinHandle<Result<!, Shutdown>>,
        events: mpsc::UnboundedReceiver<Event>,
        channels: mpsc::UnboundedReceiver<MasterChannel<NullHandler>>,
    }

    impl FaultyServer {
        fn spawn(listener: FaultyListener, identify: bool) -> Self {
            Self::spawn_with(listener, identify, LinkIdConfig::new())
        }

        fn spawn_with(listener: FaultyListener, identify: bool, config: LinkIdConfig) -> Self {
            Self::create(listener, identify, None, Duration::ZERO, true, config)
        }

        /// A server whose handler drops each session it starts without running it
        fn dropping_sessions(listener: FaultyListener) -> Self {
            Self::create(
                listener,
                false,
                None,
                Duration::ZERO,
                false,
                LinkIdConfig::new(),
            )
        }

        /// A server, with one identification at a time, whose handler identifies every peer
        /// but those from `direct`, which it accepts directly
        fn identifying_all_but(listener: FaultyListener, direct: std::net::IpAddr) -> Self {
            Self::create(
                listener,
                true,
                Some(direct),
                Duration::ZERO,
                true,
                one_link_id_task(),
            )
        }

        /// A server, with one identification at a time, whose handler identifies every peer
        /// and takes `delay` to say so
        fn slow_to_accept(listener: FaultyListener, delay: Duration) -> Self {
            Self::create(listener, true, None, delay, true, one_link_id_task())
        }

        fn create(
            listener: FaultyListener,
            identify: bool,
            direct: Option<std::net::IpAddr>,
            accept_delay: Duration,
            run: bool,
            config: LinkIdConfig,
        ) -> Self {
            let (events_tx, events) = mpsc::unbounded_channel();
            let (channels_tx, channels) = mpsc::unbounded_channel();
            let handler = Handler {
                identify,
                direct,
                accept_delay,
                reject: false,
                run,
                events: events_tx,
                channels: channels_tx,
            };
            let (signal, shutdown_listener) = crate::util::shutdown::shutdown_signal();
            let task = AcceptTask::new(listener, shutdown_listener, config, true, handler);
            Self {
                handle: ServerHandle { addr: None, signal },
                task: tokio::spawn(task.run()),
                events,
                channels,
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn accepts_after_accept_errors() {
        watchdog(async {
            let (listener, mut peers) = FaultyListener::new(&[UNKNOWN, RESET, UNKNOWN]);
            let _client = peers.connect(LOOPBACK);
            let mut server = FaultyServer::spawn(listener, false);

            expect_attempt_gaps(
                &mut peers.attempts,
                &[ACCEPT_ERROR_DELAY, Duration::ZERO, ACCEPT_ERROR_DELAY],
            )
            .await;
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            assert_eq!(server.events.recv().await, Some(Event::Start));
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn link_identity_during_accept_error_delay_does_not_cut_it_short() {
        watchdog(async {
            let (listener, mut peers) = FaultyListener::new(&[Fault::None, UNKNOWN]);
            let (mut client, _) = peers.connect(LOOPBACK);
            let mut server = FaultyServer::spawn(listener, true);

            peers.attempts.recv().await.unwrap();
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            let failed_at = peers.attempts.recv().await.unwrap();

            // identifying the accepted connection ends the select while the server waits to retry
            client.write_all(&OUTSTATION_REQUEST).await.unwrap();
            assert_eq!(
                server.events.recv().await,
                Some(Event::AcceptLinkId(1024, 1))
            );
            assert_eq!(
                server.events.recv().await,
                Some(Event::StartWithLinkId(1024, 1))
            );
            assert_eq!(failed_at.elapsed(), Duration::ZERO);

            let retried_at = peers.attempts.recv().await.unwrap();
            assert_eq!(retried_at.duration_since(failed_at), ACCEPT_ERROR_DELAY);
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_handle_during_accept_error_delay_stops_server() {
        watchdog(async {
            let (listener, mut peers) = FaultyListener::new(&[UNKNOWN]);
            let server = FaultyServer::spawn(listener, false);

            let failed_at = peers.attempts.recv().await.unwrap();
            tokio::time::advance(Duration::from_millis(500)).await;
            assert!(!server.task.is_finished());

            drop(server.handle);
            let Err(Shutdown { .. }) = server.task.await.unwrap();
            assert!(failed_at.elapsed() < ACCEPT_ERROR_DELAY);
            assert_eq!(peers.attempts.recv().await, None);
        })
        .await;
    }

    // catches a handle whose `shutdown` doesn't reach the accept loop: the handle is alive
    #[tokio::test(start_paused = true)]
    async fn shutting_down_the_server_stops_it() {
        watchdog(async {
            let (listener, _peers) = FaultyListener::new(&[]);
            let server = FaultyServer::spawn(listener, false);
            server.handle.shutdown();
            let Err(Shutdown { .. }) = server.task.await.unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn dropping_handle_during_connection_errors_stops_server() {
        static RESETS: [Fault; 1000] = [RESET; 1000];
        watchdog(async {
            let (listener, mut peers) = FaultyListener::new(&RESETS);
            let server = FaultyServer::spawn(listener, false);

            peers.attempts.recv().await.unwrap();
            drop(server.handle);
            let Err(Shutdown { .. }) = server.task.await.unwrap();
            let mut count = 1;
            while peers.attempts.recv().await.is_some() {
                count += 1;
            }
            assert!(count < RESETS.len(), "{count}");
        })
        .await;
    }

    const LINK_ID_TIMEOUT: Duration = Duration::from_secs(2);

    /// one identification at a time, each given [`LINK_ID_TIMEOUT`]
    fn one_link_id_task() -> LinkIdConfig {
        LinkIdConfig::new()
            .max_tasks(NonZeroUsize::MIN)
            .timeout(Period::saturating(LINK_ID_TIMEOUT))
    }

    /// Catches a change to the default link identification timeout of 5 seconds
    #[tokio::test(start_paused = true)]
    async fn by_default_a_silent_peer_is_closed_after_five_seconds() {
        watchdog(async {
            let start = Instant::now();
            let (listener, mut peers) = FaultyListener::new(&[]);
            let (mut silent, silent_addr) = peers.connect(LOOPBACK);
            let mut server = FaultyServer::spawn(listener, true);
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            assert_eq!(peers.accepts(silent_addr).await, start);

            assert_closed(&mut silent).await;
            assert_eq!(start.elapsed(), Duration::from_secs(5));
        })
        .await;
    }

    /// Catches a link identification timeout added to the clock without the clamp the session's
    /// sleeps use: Tokio rounds a deadline up to its next millisecond without checking for
    /// overflow, so one within a millisecond of the latest instant panics when the timer starts.
    #[tokio::test(start_paused = true)]
    async fn a_link_id_timeout_ending_just_before_the_latest_instant_does_not_panic() {
        watchdog(async {
            let (stream, _peer) = tokio::io::duplex(LINK_HEADER_LENGTH);
            let mut phys = PhysLayer::duplex(stream);
            let timeout = Period::saturating(
                longest_delay_from(Instant::now()).saturating_sub(Duration::from_micros(500)),
            );

            let identify = identify_or_timeout(&mut phys, PhysDecodeLevel::Nothing, timeout);
            assert!(poll_once(pin!(identify)).is_pending());
        })
        .await;
    }

    /// the session on `peer` answers a link status request
    async fn answers(peer: &mut tokio::io::DuplexStream) {
        peer.write_all(&OUTSTATION_REQUEST).await.unwrap();
        let mut reply = [0; 10];
        peer.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, MASTER_REPLY);
    }

    /// the next event is the accept of a peer that then sends `OUTSTATION_REQUEST`'s header, and
    /// its identification starts a session
    async fn identifies(server: &mut FaultyServer, peer: &mut tokio::io::DuplexStream) {
        assert_eq!(server.events.recv().await, Some(Event::Accept));
        peer.write_all(&OUTSTATION_REQUEST).await.unwrap();
        assert_eq!(
            server.events.recv().await,
            Some(Event::AcceptLinkId(1024, 1))
        );
        assert_eq!(
            server.events.recv().await,
            Some(Event::StartWithLinkId(1024, 1))
        );
    }

    // catches an identification whose place isn't freed when it times out: the next peer would
    // be closed
    #[tokio::test(start_paused = true)]
    async fn a_silent_peer_is_closed_at_the_link_id_timeout_and_frees_its_slot() {
        watchdog(async {
            let start = Instant::now();
            let (listener, mut peers) = FaultyListener::new(&[]);
            let (mut silent, silent_addr) = peers.connect(LOOPBACK);
            let mut server = FaultyServer::spawn_with(listener, true, one_link_id_task());
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            assert_eq!(peers.accepts(silent_addr).await, start);

            assert_closed(&mut silent).await;
            assert_eq!(start.elapsed(), LINK_ID_TIMEOUT);

            // the next event is the accept of the next peer, so the silent one reported nothing
            let (mut next, _) = peers.connect(LOOPBACK);
            identifies(&mut server, &mut next).await;
        })
        .await;
    }

    // catches accepting a waiting peer before handing off an identified one, which a steady stream
    // of connections would starve
    #[tokio::test(start_paused = true)]
    async fn an_identified_peer_is_handed_off_before_the_next_peer_is_accepted() {
        watchdog(async {
            let (listener, mut peers) = FaultyListener::new(&[]);
            let (mut first, first_addr) = peers.connect(LOOPBACK);
            let mut server = FaultyServer::spawn(listener, true);
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            peers.accepts(first_addr).await;

            // the first peer's identification and the next peer are ready at the same time
            first.write_all(&OUTSTATION_REQUEST).await.unwrap();
            let (_next, next_addr) = peers.connect(LOOPBACK);

            assert_eq!(
                server.events.recv().await,
                Some(Event::AcceptLinkId(1024, 1))
            );
            assert_eq!(
                server.events.recv().await,
                Some(Event::StartWithLinkId(1024, 1))
            );
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            peers.accepts(next_addr).await;
        })
        .await;
    }

    // catches a server that stops accepting when every identification place is taken, or that
    // has a place more than configured: the peer over the limit would wait, and be closed only
    // when its own identification timed out. And one that doesn't free a place when an
    // identification succeeds: the last peer would be closed
    #[tokio::test(start_paused = true)]
    async fn a_peer_to_identify_when_every_place_is_taken_is_closed_at_once() {
        watchdog(async {
            let start = Instant::now();
            let (listener, mut peers) = FaultyListener::new(&[]);
            let (mut first, _) = peers.connect(LOOPBACK);
            let (mut refused, _) = peers.connect(LOOPBACK);
            let mut server = FaultyServer::spawn_with(listener, true, one_link_id_task());
            assert_eq!(server.events.recv().await, Some(Event::Accept));

            // the handler still hears of it, then the server closes it
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            assert_closed(&mut refused).await;
            assert_eq!(start.elapsed(), Duration::ZERO);

            // identifying the first peer frees the place
            first.write_all(&OUTSTATION_REQUEST).await.unwrap();
            assert_eq!(
                server.events.recv().await,
                Some(Event::AcceptLinkId(1024, 1))
            );
            assert_eq!(
                server.events.recv().await,
                Some(Event::StartWithLinkId(1024, 1))
            );
            let (mut last, _) = peers.connect(LOOPBACK);
            identifies(&mut server, &mut last).await;
        })
        .await;
    }

    // catches a server that stops accepting when every identification place is taken, and one
    // that checks for a place before the handler decides: a peer the handler accepts directly
    // needs none
    #[tokio::test(start_paused = true)]
    async fn a_peer_accepted_directly_is_served_when_every_place_is_taken() {
        watchdog(async {
            let direct = std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1));
            let start = Instant::now();
            let (listener, mut peers) = FaultyListener::new(&[]);
            let (_silent, _) = peers.connect(LOOPBACK);
            let mut server = FaultyServer::identifying_all_but(listener, direct);
            assert_eq!(server.events.recv().await, Some(Event::Accept));

            let (mut peer, _) = peers.connect(direct);
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            assert_eq!(server.events.recv().await, Some(Event::Start));
            let channel = server.channels.recv().await.unwrap();
            channel.enable();
            answers(&mut peer).await;
            assert_eq!(start.elapsed(), Duration::ZERO);
        })
        .await;
    }

    // catches a full pool that counts an identification that finished while the handler was
    // deciding: the place is free, but the next peer would be closed
    #[tokio::test(start_paused = true)]
    async fn a_place_freed_while_the_handler_decides_is_used() {
        watchdog(async {
            let start = Instant::now();
            let decides_in = Duration::from_secs(3);
            let (listener, mut peers) = FaultyListener::new(&[]);
            let (_silent, _) = peers.connect(LOOPBACK);
            let mut server = FaultyServer::slow_to_accept(listener, decides_in);
            assert_eq!(server.events.recv().await, Some(Event::Accept));

            // the silent peer's identification runs from 3 s and times out at 5 s, while the
            // handler decides on the next peer, from 4 s to 7 s
            tokio::time::sleep(Duration::from_secs(4)).await;
            let (mut next, _) = peers.connect(LOOPBACK);
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            tokio::time::sleep(Duration::from_secs(4)).await;
            next.write_all(&OUTSTATION_REQUEST).await.unwrap();
            assert_eq!(
                server.events.recv().await,
                Some(Event::AcceptLinkId(1024, 1))
            );
            assert_eq!(start.elapsed(), Duration::from_secs(8));
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_handle_closes_peers_being_identified_without_starting_sessions() {
        watchdog(async {
            let start = Instant::now();
            let (listener, mut peers) = FaultyListener::new(&[]);
            let (mut first, _) = peers.connect(LOOPBACK);
            let (mut second, _) = peers.connect(LOOPBACK);
            let mut server = FaultyServer::spawn(listener, true);
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            assert_eq!(server.events.recv().await, Some(Event::Accept));

            drop(server.handle);
            let Err(Shutdown { .. }) = server.task.await.unwrap();
            assert_closed(&mut first).await;
            assert_closed(&mut second).await;
            // closed by the shutdown, not by the identification timeout
            assert_eq!(start.elapsed(), Duration::ZERO);
            // the handler was dropped without starting a session
            assert_eq!(server.events.recv().await, None);
            assert!(server.channels.recv().await.is_none());
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_closed_session_ends_its_channel_and_the_next_connection_is_served() {
        watchdog(async {
            let (listener, mut peers) = FaultyListener::new(&[]);
            let (mut first, _) = peers.connect(LOOPBACK);
            let mut server = FaultyServer::spawn(listener, false);
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            assert_eq!(server.events.recv().await, Some(Event::Start));
            let channel = server.channels.recv().await.unwrap();
            channel.enable();
            answers(&mut first).await;

            drop(first);
            // the session has seen the connection close
            tokio::time::sleep(Duration::from_millis(1)).await;
            assert_eq!(call_task(&channel).await, PollErrorKind::Shutdown);

            let (mut second, _) = peers.connect(LOOPBACK);
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            assert_eq!(server.events.recv().await, Some(Event::Start));
            let channel = server.channels.recv().await.unwrap();
            channel.enable();
            answers(&mut second).await;
        })
        .await;
    }

    // catches a session that keeps the connection open, or keeps serving its channel, when the
    // handler drops it without running it
    #[tokio::test(start_paused = true)]
    async fn a_session_dropped_without_running_closes_its_connection_and_channel() {
        watchdog(async {
            let (listener, mut peers) = FaultyListener::new(&[]);
            let (mut peer, _) = peers.connect(LOOPBACK);
            let mut server = FaultyServer::dropping_sessions(listener);
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            assert_eq!(server.events.recv().await, Some(Event::Start));
            let channel = server.channels.recv().await.unwrap();

            assert_closed(&mut peer).await;
            let added = channel
                .add_association(EndpointAddress::try_new(1024).unwrap(), quiet(), null())
                .await;
            assert_eq!(
                added.unwrap_err(),
                AssociationError::from(Shutdown::default())
            );
        })
        .await;
    }

    // catches a session shut down before it was enabled that fails the requests in its channel's
    // queue with its connection still open
    #[tokio::test(start_paused = true)]
    async fn a_session_never_enabled_closes_its_connection_before_its_queued_requests_fail() {
        watchdog(async {
            let (stream, peer) = tokio::io::duplex(1024);
            let (session, channel) = AcceptedSession::<NullHandler>::create(
                PhysLayer::duplex(stream),
                "127.0.0.1:20000".parse().unwrap(),
                0,
                accept_config(),
                None,
            );
            tokio::spawn(session.run());
            let association = channel
                .add_association(EndpointAddress::try_new(1024).unwrap(), quiet(), null())
                .await
                .unwrap();

            let peer = Mutex::new(peer);
            let (seen, closed) = tokio::sync::oneshot::channel();
            // the queue drops the request, and the bindings' callbacks report that as they drop
            let on_drop = DropGuard::new(seen, move |seen| {
                seen.send(sees_close(&peer)).unwrap();
            });
            let promise = Promise::callback(move |_| drop(DropGuard::dismiss(on_drop)));
            let request = RequestMsg::CheckLinkStatus(promise);
            association.send_request(request).await.unwrap();
            // before the session runs again, so it leaves the request in the queue
            channel.shutdown();
            assert_eq!(closed.await, Ok(true));
        })
        .await;
    }

    // catches a session that holds a handle to its own channel, which would keep it running
    // after the user drops theirs
    #[tokio::test(start_paused = true)]
    async fn dropping_the_last_channel_handle_ends_a_running_session() {
        watchdog(async {
            let (listener, mut peers) = FaultyListener::new(&[]);
            let (mut peer, _) = peers.connect(LOOPBACK);
            let mut server = FaultyServer::spawn(listener, false);
            assert_eq!(server.events.recv().await, Some(Event::Accept));
            assert_eq!(server.events.recv().await, Some(Event::Start));
            let channel = server.channels.recv().await.unwrap();
            channel.enable();
            answers(&mut peer).await;

            drop(channel);
            assert_closed(&mut peer).await;
        })
        .await;
    }
}
