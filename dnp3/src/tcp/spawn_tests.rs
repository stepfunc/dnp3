// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Behavior shared by the TCP and TLS client spawn functions of the master and the outstation

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::TcpListener;

use crate::app::{ConnectStrategy, Period};
use crate::decode::PhysDecodeLevel;
use crate::link::EndpointAddress;
use crate::master::{
    FileAction, FileError, FileReader, MasterApplication, MasterBuilder, MasterChannel,
    MasterChannelConfig, MasterConfig, NoReader, ReadHandler,
};
use crate::outstation::{OutstationChannel, OutstationConfig};
use crate::phys::{PhysAddr, PhysLayer, PhysSettings, DEFAULT_WRITE_TIMEOUT};
use crate::tcp::client::BLACK_HOLE;
#[cfg(feature = "enable-tls")]
use crate::tcp::tls::MinTlsVersion;
use crate::tcp::{
    ClientConnectionHandler, ClientState, ConnectionInfo, Endpoint, EndpointList, TcpClient,
};
use crate::util::test_support::{
    self, outstation_builder, spawn_null_outstation, watchdog, Timeline, MASTER_REPLY,
    MASTER_REQUEST, NULL_UNSOLICITED_HEADER, OUTSTATION_REPLY, OUTSTATION_REQUEST,
};

const MASTER: u16 = 1;
const OUTSTATION: u16 = 1024;

const TIMEOUT: Duration = Duration::from_secs(5);

/// Expect the next state to be `state`, reported within [`TIMEOUT`]
async fn expect(states: &mut Timeline<ClientState>, state: ClientState) {
    tokio::time::timeout(TIMEOUT, states.expect_state(state))
        .await
        .unwrap();
}

struct Peer {
    listener: TcpListener,
}

impl Peer {
    async fn new() -> Self {
        Self {
            listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
        }
    }

    fn endpoints(&self) -> EndpointList {
        EndpointList::new(self.listener.local_addr().unwrap().to_string())
    }

    async fn accept(&self) -> tokio::net::TcpStream {
        let (stream, _) = tokio::time::timeout(TIMEOUT, self.listener.accept())
            .await
            .unwrap()
            .unwrap();
        stream
    }
}

async fn read<const N: usize>(phys: &mut PhysLayer) -> [u8; N] {
    let mut buffer = [0; N];
    let mut count = 0;
    while count < N {
        let (n, _) = tokio::time::timeout(
            TIMEOUT,
            phys.read(&mut buffer[count..], PhysDecodeLevel::Nothing),
        )
        .await
        .unwrap()
        .unwrap();
        count = count.saturating_add(n);
    }
    buffer
}

async fn write(phys: &mut PhysLayer, bytes: &[u8]) {
    let settings = PhysSettings {
        level: PhysDecodeLevel::Nothing,
        write_timeout: DEFAULT_WRITE_TIMEOUT,
    };
    phys.write_frame(bytes, PhysAddr::NONE, settings)
        .await
        .unwrap();
}

async fn exchange(phys: &mut PhysLayer, request: &[u8], expected: &[u8]) {
    write(phys, request).await;
    assert_eq!(read::<10>(phys).await, expected);
}

/// read the null unsolicited response an outstation sends when a connection opens
async fn read_null_unsolicited(phys: &mut PhysLayer) {
    let frame = read::<17>(phys).await;
    assert_eq!(frame[..10], NULL_UNSOLICITED_HEADER);
}

fn strategy() -> ConnectStrategy {
    ConnectStrategy::new(
        Period::from_secs(1),
        Period::from_secs(10),
        Period::from_secs(1),
    )
}

fn master_config() -> MasterChannelConfig {
    MasterChannelConfig::new(MasterConfig::new(EndpointAddress::try_new(MASTER).unwrap()))
}

fn outstation_config() -> OutstationConfig {
    test_support::outstation_config(OUTSTATION, MASTER)
}

/// Spawn a disabled outstation with handlers that do nothing on `client`
fn spawn_outstation_on(client: TcpClient) -> OutstationChannel {
    let (builder, channel, _) = outstation_builder(outstation_config());
    spawn_null_outstation(builder.tcp_client(client));
    channel
}

/// The application of the masters spawned here, whose file reads report how they're aborted
struct SpawnedMaster;

impl ReadHandler for SpawnedMaster {}

impl MasterApplication for SpawnedMaster {
    type RequestReader = NoReader;
    type FileReader = AbortReader;
}

/// A file reader that passes the error of an aborted read to its callback
struct AbortReader(Box<dyn FnMut(FileError) + Send>);

impl FileReader for AbortReader {
    fn opened(&mut self, _: u32) -> FileAction {
        FileAction::Continue
    }

    async fn block_received(&mut self, _: u32, _: &[u8]) -> FileAction {
        FileAction::Continue
    }

    fn aborted(&mut self, err: FileError) {
        (self.0)(err)
    }

    fn completed(&mut self) {}
}

/// Spawn a disabled master with no associations on `client`
fn spawn_master_on(client: TcpClient) -> MasterChannel<SpawnedMaster> {
    let (builder, channel) = MasterBuilder::new(master_config());
    tokio::spawn(builder.tcp_client(client).run());
    channel
}

/// Spawn a master TCP client that reports its states
fn spawn_master(
    endpoints: EndpointList,
    strategy: ConnectStrategy,
) -> (MasterChannel<SpawnedMaster>, Timeline<ClientState>) {
    let (listener, timeline) = Timeline::new();
    let client = TcpClient::new(endpoints.connect_strategy(strategy)).listener(listener);
    (spawn_master_on(client), timeline)
}

/// Spawn a master TLS client that reports its states
#[cfg(feature = "enable-tls")]
fn spawn_tls_master(
    endpoints: EndpointList,
    strategy: ConnectStrategy,
) -> (MasterChannel<SpawnedMaster>, Timeline<ClientState>) {
    let (listener, timeline) = Timeline::new();
    let client = TcpClient::new(endpoints.connect_strategy(strategy))
        .listener(listener)
        .tls(test_support::tls::client_config(MinTlsVersion::V12));
    (spawn_master_on(client), timeline)
}

#[tokio::test]
async fn master_tcp_client_runs_a_master_session_over_tcp() {
    let peer = Peer::new().await;
    let (channel, mut states) = spawn_master(peer.endpoints(), strategy());
    expect(&mut states, ClientState::Disabled).await;
    channel.enable();
    expect(&mut states, ClientState::Connecting).await;
    let mut phys = PhysLayer::tcp(peer.accept().await);
    expect(&mut states, ClientState::Connected).await;
    exchange(&mut phys, &OUTSTATION_REQUEST, &MASTER_REPLY).await;
    drop(channel);
    expect(&mut states, ClientState::Shutdown).await;
}

#[tokio::test]
async fn outstation_tcp_client_runs_an_outstation_session_over_tcp() {
    let peer = Peer::new().await;
    let (listener, mut states) = Timeline::new();
    let handle = spawn_outstation_on(
        TcpClient::new(peer.endpoints().connect_strategy(strategy())).listener(listener),
    );
    expect(&mut states, ClientState::Disabled).await;
    handle.enable();
    expect(&mut states, ClientState::Connecting).await;
    let mut phys = PhysLayer::tcp(peer.accept().await);
    expect(&mut states, ClientState::Connected).await;
    read_null_unsolicited(&mut phys).await;
    exchange(&mut phys, &MASTER_REQUEST, &OUTSTATION_REPLY).await;
    drop(handle);
    expect(&mut states, ClientState::Shutdown).await;
}

/// The master address an outstation client's connection handler sets, replacing [`MASTER`]
const NEW_MASTER: u16 = 2;

/// Supplies its connection infos in order, then waits
struct ScriptedHandler(VecDeque<ConnectionInfo>);

impl ClientConnectionHandler for ScriptedHandler {
    fn endpoint_span_name(&self) -> String {
        "scripted".to_string()
    }

    fn disconnected(&mut self, _: SocketAddr, _: Option<&str>) -> Duration {
        Duration::ZERO
    }

    fn next(&mut self) -> Result<ConnectionInfo, Duration> {
        self.0.pop_front().ok_or(Duration::from_secs(60))
    }
}

/// The link header of unconfirmed user data from the outstation to `master` with the length field
/// `length` (the header fields plus the user data)
fn header_to(master: u16, length: u8) -> [u8; 10] {
    use crate::util::test_support::{link_frame, OUTSTATION_USER_DATA};
    // a frame of `length - 5` bytes of user data starts with the header to check
    let body = vec![0; usize::from(length).checked_sub(5).unwrap()];
    let frame = link_frame(OUTSTATION_USER_DATA, master, OUTSTATION, &body);
    frame[..10].try_into().unwrap()
}

/// READ requests of class 0 data with sequence numbers 1 and 2
const CLASS_0_READ_SEQ_1: [u8; 5] = [0xC1, 0x01, 0x3C, 0x01, 0x06];
const CLASS_0_READ_SEQ_2: [u8; 5] = [0xC2, 0x01, 0x3C, 0x01, 0x06];

/// A frame from `master` carrying a whole application fragment
fn request(master: u16, fragment: &[u8]) -> Vec<u8> {
    use crate::util::test_support::{segment_frame, transport_header, MASTER_USER_DATA};
    segment_frame(
        MASTER_USER_DATA,
        OUTSTATION,
        master,
        transport_header(true, true, 0),
        fragment,
    )
}

/// Expect an outstation session on `phys`, whose null unsolicited response is still unconfirmed,
/// to talk to `master` and ignore `ignored`
async fn expect_session_with(phys: &mut PhysLayer, master: u16, ignored: u16) {
    // the null unsolicited response goes to the master, which confirms it
    let null_unsolicited = read::<17>(phys).await;
    assert_eq!(null_unsolicited[..10], header_to(master, 10));
    let uns_seq = null_unsolicited[11] & 0x0F;
    write(phys, &request(master, &[0xD0 | uns_seq, 0x00])).await;

    expect_answers_only(phys, master, ignored).await;
}

/// Expect the outstation on `phys` to discard a READ from `ignored` and answer one from `master`
async fn expect_answers_only(phys: &mut PhysLayer, master: u16, ignored: u16) {
    let requests = [
        request(ignored, &CLASS_0_READ_SEQ_1),
        request(master, &CLASS_0_READ_SEQ_2),
    ]
    .concat();
    write(phys, &requests).await;
    let response = read::<17>(phys).await;
    assert_eq!(response[..10], header_to(master, 10));
    // after the transport header: the application control (FIR, FIN, seq 2) and RESPONSE
    assert_eq!(response[11..13], [0xC2, 0x81]);
}

#[tokio::test]
async fn outstation_tcp_client_uses_the_master_address_its_connection_handler_sets() {
    watchdog(async {
        let peer = Peer::new().await;
        let (listener, mut states) = Timeline::new();
        let info = ConnectionInfo::new(Endpoint::address(peer.listener.local_addr().unwrap()))
            .master_address(EndpointAddress::try_new(NEW_MASTER).unwrap());
        let handle = spawn_outstation_on(
            TcpClient::with_handler(Box::new(ScriptedHandler([info].into()))).listener(listener),
        );
        expect(&mut states, ClientState::Disabled).await;
        handle.enable();
        let mut phys = PhysLayer::tcp(peer.accept().await);
        expect_session_with(&mut phys, NEW_MASTER, MASTER).await;
    })
    .await;
}

/// A master address that only an open that fails supplies
const FAILED_OPEN_MASTER: u16 = 3;

/// A master address that a later successful open supplies, replacing [`NEW_MASTER`]
const LATER_MASTER: u16 = 4;

// catches a client that forgets the master address when a later successful open supplies none,
// that takes it from an open that fails, or that keeps an earlier one when a later successful open
// supplies another
#[tokio::test]
async fn outstation_tcp_client_keeps_the_master_address_until_a_successful_open_supplies_another() {
    watchdog(async {
        let peer = Peer::new().await;
        let peer_endpoint = Endpoint::address(peer.listener.local_addr().unwrap());
        let attempts = [
            ConnectionInfo::new(peer_endpoint.clone())
                .master_address(EndpointAddress::try_new(NEW_MASTER).unwrap()),
            ConnectionInfo::new(Endpoint::address(BLACK_HOLE))
                .timeout(Period::from_millis(10))
                .master_address(EndpointAddress::try_new(FAILED_OPEN_MASTER).unwrap()),
            ConnectionInfo::new(peer_endpoint.clone()),
            ConnectionInfo::new(peer_endpoint)
                .master_address(EndpointAddress::try_new(LATER_MASTER).unwrap()),
        ];
        let handle = spawn_outstation_on(TcpClient::with_handler(Box::new(ScriptedHandler(
            attempts.into(),
        ))));
        handle.enable();

        let mut phys = PhysLayer::tcp(peer.accept().await);
        let null_unsolicited = read::<17>(&mut phys).await;
        assert_eq!(null_unsolicited[..10], header_to(NEW_MASTER, 10));
        drop(phys);

        let mut phys = PhysLayer::tcp(peer.accept().await);
        expect_session_with(&mut phys, NEW_MASTER, MASTER).await;
        drop(phys);

        // the null unsolicited response was confirmed, so this session starts with requests
        let mut phys = PhysLayer::tcp(peer.accept().await);
        expect_answers_only(&mut phys, LATER_MASTER, NEW_MASTER).await;
    })
    .await;
}

#[cfg(feature = "enable-tls")]
mod tls {
    use super::*;
    use crate::tcp::tls::MinTlsVersion;
    use crate::util::test_support::tls::{client_config, server_config};

    async fn accept_tls(peer: &Peer) -> PhysLayer {
        server_config(MinTlsVersion::V12)
            .handle_connection(peer.accept().await)
            .await
            .unwrap()
    }

    /// Spawn an outstation TLS client that reports its states
    fn spawn_tls_outstation(endpoints: EndpointList) -> (OutstationChannel, Timeline<ClientState>) {
        let (listener, timeline) = Timeline::new();
        let handle = spawn_outstation_on(
            TcpClient::new(endpoints.connect_strategy(strategy()))
                .listener(listener)
                .tls(client_config(MinTlsVersion::V12)),
        );
        (handle, timeline)
    }

    #[tokio::test]
    async fn master_tls_client_runs_a_master_session_over_tls() {
        let peer = Peer::new().await;
        let (channel, mut states) = spawn_tls_master(peer.endpoints(), strategy());
        expect(&mut states, ClientState::Disabled).await;
        channel.enable();
        expect(&mut states, ClientState::Connecting).await;
        let mut phys = accept_tls(&peer).await;
        assert!(matches!(phys, PhysLayer::Tls(_)));
        expect(&mut states, ClientState::Connected).await;
        exchange(&mut phys, &OUTSTATION_REQUEST, &MASTER_REPLY).await;
        drop(channel);
        expect(&mut states, ClientState::Shutdown).await;
    }

    #[tokio::test]
    async fn outstation_tls_client_runs_an_outstation_session_over_tls() {
        let peer = Peer::new().await;
        let (handle, mut states) = spawn_tls_outstation(peer.endpoints());
        expect(&mut states, ClientState::Disabled).await;
        handle.enable();
        expect(&mut states, ClientState::Connecting).await;
        let mut phys = accept_tls(&peer).await;
        expect(&mut states, ClientState::Connected).await;
        read_null_unsolicited(&mut phys).await;
        exchange(&mut phys, &MASTER_REQUEST, &OUTSTATION_REPLY).await;
        drop(handle);
        expect(&mut states, ClientState::Shutdown).await;
    }

    #[tokio::test]
    async fn master_tls_client_does_not_connect_to_a_plain_tcp_peer() {
        let peer = Peer::new().await;
        let (channel, mut states) = spawn_tls_master(peer.endpoints(), strategy());
        expect(&mut states, ClientState::Disabled).await;
        channel.enable();
        expect(&mut states, ClientState::Connecting).await;
        // the peer closes the connection instead of answering the ClientHello
        drop(peer.accept().await);
        expect(
            &mut states,
            ClientState::WaitAfterFailedConnect(Duration::from_secs(1)),
        )
        .await;
    }

    #[tokio::test]
    async fn outstation_tls_client_does_not_connect_to_a_plain_tcp_peer() {
        let peer = Peer::new().await;
        let (handle, mut states) = spawn_tls_outstation(peer.endpoints());
        expect(&mut states, ClientState::Disabled).await;
        handle.enable();
        expect(&mut states, ClientState::Connecting).await;
        // the peer closes the connection instead of answering the ClientHello
        drop(peer.accept().await);
        expect(
            &mut states,
            ClientState::WaitAfterFailedConnect(Duration::from_secs(1)),
        )
        .await;
    }
}

/// The connect, retry, disable and shutdown sequence of a TCP or TLS client
///
/// The tests with a paused clock run a master with no associations, so the client's own waits
/// (and the TLS handshake timeout) are the only timers while a task waits on a socket, and the
/// clock jumps only to the end of them.
mod lifecycle {
    use super::*;
    use crate::app::{Listener, MaybeAsync};
    use crate::master::messages::RequestMsg;
    use crate::master::promise::Promise;
    use crate::master::{AssociationHandle, Classes, FileReadConfig, ReadRequest, TaskError};
    use crate::master::{FileErrorKind, TaskErrorKind};
    use crate::util::test_support::watchdog;
    use std::io::Read;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpSocket;
    use tokio::sync::oneshot;

    const fn secs(x: u64) -> Duration {
        Duration::from_secs(x)
    }

    /// A socket bound to a local port without listening, so connections to it are refused
    fn refusing_port() -> (TcpSocket, EndpointList) {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let endpoints = EndpointList::new(socket.local_addr().unwrap().to_string());
        (socket, endpoints)
    }

    /// Accept without a timeout, which would make a paused clock jump
    async fn accept(listener: &TcpListener) -> tokio::net::TcpStream {
        listener.accept().await.unwrap().0
    }

    async fn assert_closed(stream: &mut tokio::net::TcpStream) {
        let mut buffer = [0; 16];
        assert_eq!(stream.read(&mut buffer).await.unwrap(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn failed_connects_retry_with_growing_delays_until_a_session_resets_them() {
        watchdog(async {
            let (socket, endpoints) = refusing_port();
            let (channel, mut timeline) = spawn_master(
                endpoints,
                ConnectStrategy::new(
                    Period::from_secs(1),
                    Period::from_secs(4),
                    Period::from_secs(3),
                ),
            );
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;
            timeline
                .expect(secs(0), ClientState::WaitAfterFailedConnect(secs(1)))
                .await;
            timeline.expect(secs(1), ClientState::Connecting).await;
            timeline
                .expect(secs(1), ClientState::WaitAfterFailedConnect(secs(2)))
                .await;
            timeline.expect(secs(3), ClientState::Connecting).await;
            timeline
                .expect(secs(3), ClientState::WaitAfterFailedConnect(secs(4)))
                .await;
            timeline.expect(secs(7), ClientState::Connecting).await;
            timeline
                .expect(secs(7), ClientState::WaitAfterFailedConnect(secs(4)))
                .await;

            let listener = socket.listen(1024).unwrap();
            timeline.expect(secs(11), ClientState::Connecting).await;
            let stream = accept(&listener).await;
            timeline.expect(secs(11), ClientState::Connected).await;

            // refuse connections again, then end the session
            drop(listener);
            drop(stream);
            timeline
                .expect(secs(11), ClientState::WaitAfterDisconnect(secs(3)))
                .await;
            timeline.expect(secs(14), ClientState::Connecting).await;
            timeline
                .expect(secs(14), ClientState::WaitAfterFailedConnect(secs(1)))
                .await;
            timeline.expect(secs(15), ClientState::Connecting).await;
            timeline
                .expect(secs(15), ClientState::WaitAfterFailedConnect(secs(2)))
                .await;
            drop(channel);
            timeline.expect(secs(15), ClientState::Shutdown).await;
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn link_error_keeps_the_connection_open_until_the_reconnect_delay_elapses() {
        watchdog(async {
            let peer = Peer::new().await;
            let (channel, mut timeline) = spawn_master(
                peer.endpoints(),
                ConnectStrategy::new(
                    Period::from_secs(1),
                    Period::from_secs(10),
                    Period::from_secs(3),
                ),
            );
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;
            let mut stream = accept(&peer.listener).await;
            timeline.expect(secs(0), ClientState::Connected).await;

            // not a link frame, which ends the session in LinkErrorMode::Close
            stream.write_all(&[0; 10]).await.unwrap();
            timeline
                .expect(secs(0), ClientState::WaitAfterDisconnect(secs(3)))
                .await;
            let mut stream = stream.into_std().unwrap();
            let mut buffer = [0; 16];
            assert_eq!(
                stream.peek(&mut buffer).map_err(|err| err.kind()),
                Err(std::io::ErrorKind::WouldBlock)
            );

            timeline.expect(secs(3), ClientState::Connecting).await;
            // the client closed the old connection before connecting again
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(TIMEOUT)).unwrap();
            assert_eq!(stream.read(&mut buffer).unwrap(), 0);
            timeline.expect(secs(3), ClientState::Connected).await;
            drop(channel);
            timeline.expect(secs(3), ClientState::Shutdown).await;
        })
        .await;
    }

    /// Catches a zero reconnect delay kept as zero, so the client reconnects without waiting
    #[tokio::test(start_paused = true)]
    async fn zero_reconnect_delay_reconnects_after_one_millisecond() {
        watchdog(async {
            let peer = Peer::new().await;
            let (channel, mut timeline) = spawn_master(
                peer.endpoints(),
                ConnectStrategy::new(
                    Period::from_secs(1),
                    Period::from_secs(10),
                    Period::saturating(Duration::ZERO),
                ),
            );
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;
            drop(accept(&peer.listener).await);
            timeline.expect(secs(0), ClientState::Connected).await;
            timeline
                .expect(secs(0), ClientState::WaitAfterDisconnect(Period::MIN))
                .await;
            timeline.expect(Period::MIN, ClientState::Connecting).await;
            let _stream = accept(&peer.listener).await;
            timeline.expect(Period::MIN, ClientState::Connected).await;
            drop(channel);
            timeline.expect(Period::MIN, ClientState::Shutdown).await;
        })
        .await;
    }

    /// Catches the 1 ms floor of a configured reconnect delay applied to the delay a custom
    /// handler returns, which would hold up a handler's immediate failover
    #[tokio::test(start_paused = true)]
    async fn a_handler_returning_a_zero_reconnect_delay_reconnects_at_once() {
        watchdog(async {
            let peer = Peer::new().await;
            let endpoint = Endpoint::address(peer.listener.local_addr().unwrap());
            let attempts = [
                ConnectionInfo::new(endpoint.clone()),
                ConnectionInfo::new(endpoint),
            ];
            let (listener, mut timeline) = Timeline::new();
            let channel = spawn_master_on(
                TcpClient::with_handler(Box::new(ScriptedHandler(attempts.into())))
                    .listener(listener),
            );
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;
            drop(accept(&peer.listener).await);
            timeline.expect(secs(0), ClientState::Connected).await;
            timeline
                .expect(secs(0), ClientState::WaitAfterDisconnect(Duration::ZERO))
                .await;
            timeline.expect(secs(0), ClientState::Connecting).await;
            let _stream = accept(&peer.listener).await;
            timeline.expect(secs(0), ClientState::Connected).await;
            drop(channel);
            timeline.expect(secs(0), ClientState::Shutdown).await;
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn disable_during_a_connect_retry_wait_stops_at_once_and_keeps_the_back_off() {
        watchdog(async {
            let (_socket, endpoints) = refusing_port();
            let (channel, mut timeline) = spawn_master(
                endpoints,
                ConnectStrategy::new(
                    Period::from_secs(5),
                    Period::from_secs(20),
                    Period::from_secs(1),
                ),
            );
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;
            timeline
                .expect(secs(0), ClientState::WaitAfterFailedConnect(secs(5)))
                .await;
            channel.disable();
            timeline.expect(secs(0), ClientState::Disabled).await;

            tokio::time::sleep(secs(30)).await;
            timeline.assert_quiet();
            channel.enable();
            timeline.expect(secs(30), ClientState::Connecting).await;
            timeline
                .expect(secs(30), ClientState::WaitAfterFailedConnect(secs(10)))
                .await;
            drop(channel);
            timeline.expect(secs(30), ClientState::Shutdown).await;
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn disable_during_a_reconnect_wait_stops_at_once() {
        watchdog(async {
            let peer = Peer::new().await;
            let (channel, mut timeline) = spawn_master(
                peer.endpoints(),
                ConnectStrategy::new(
                    Period::from_secs(1),
                    Period::from_secs(10),
                    Period::from_secs(5),
                ),
            );
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;
            drop(accept(&peer.listener).await);
            timeline.expect(secs(0), ClientState::Connected).await;
            timeline
                .expect(secs(0), ClientState::WaitAfterDisconnect(secs(5)))
                .await;
            channel.disable();
            timeline.expect(secs(0), ClientState::Disabled).await;

            tokio::time::sleep(secs(10)).await;
            timeline.assert_quiet();
            channel.enable();
            timeline.expect(secs(10), ClientState::Connecting).await;
            let _stream = accept(&peer.listener).await;
            timeline.expect(secs(10), ClientState::Connected).await;
            drop(channel);
            timeline.expect(secs(10), ClientState::Shutdown).await;
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_during_a_connect_retry_wait_stops_at_once() {
        watchdog(async {
            let (_socket, endpoints) = refusing_port();
            let (channel, mut timeline) = spawn_master(
                endpoints,
                ConnectStrategy::new(
                    Period::from_secs(5),
                    Period::from_secs(20),
                    Period::from_secs(1),
                ),
            );
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;
            timeline
                .expect(secs(0), ClientState::WaitAfterFailedConnect(secs(5)))
                .await;
            drop(channel);
            timeline.expect(secs(0), ClientState::Shutdown).await;
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_during_a_reconnect_wait_stops_at_once() {
        watchdog(async {
            let peer = Peer::new().await;
            let (channel, mut timeline) = spawn_master(
                peer.endpoints(),
                ConnectStrategy::new(
                    Period::from_secs(1),
                    Period::from_secs(10),
                    Period::from_secs(5),
                ),
            );
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;
            drop(accept(&peer.listener).await);
            timeline.expect(secs(0), ClientState::Connected).await;
            timeline
                .expect(secs(0), ClientState::WaitAfterDisconnect(secs(5)))
                .await;
            drop(channel);
            timeline.expect(secs(0), ClientState::Shutdown).await;
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn disable_during_a_session_closes_the_connection_until_enabled() {
        watchdog(async {
            let peer = Peer::new().await;
            let (channel, mut timeline) = spawn_master(
                peer.endpoints(),
                ConnectStrategy::new(
                    Period::from_secs(1),
                    Period::from_secs(10),
                    Period::from_secs(5),
                ),
            );
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;
            let mut stream = accept(&peer.listener).await;
            timeline.expect(secs(0), ClientState::Connected).await;
            channel.disable();
            timeline.expect(secs(0), ClientState::Disabled).await;
            assert_closed(&mut stream).await;

            tokio::time::sleep(secs(10)).await;
            timeline.assert_quiet();
            channel.enable();
            timeline.expect(secs(10), ClientState::Connecting).await;
            let mut stream = accept(&peer.listener).await;
            timeline.expect(secs(10), ClientState::Connected).await;
            drop(channel);
            timeline.expect(secs(10), ClientState::Shutdown).await;
            assert_closed(&mut stream).await;
        })
        .await;
    }

    // catches a connect that only a shutdown cancels, so a disable would wait for an attempt that
    // may never end, and one that reports the cancelled attempt as failed and waits to retry it
    #[tokio::test(start_paused = true)]
    async fn disable_during_a_stalled_connect_stops_at_once_and_reports_no_failure() {
        watchdog(async {
            let (channel, mut timeline) = spawn_master(black_hole(), strategy());
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;
            tokio::time::sleep(secs(3)).await;
            channel.disable();
            timeline.expect(secs(3), ClientState::Disabled).await;

            tokio::time::sleep(secs(60)).await;
            timeline.assert_quiet();
            drop(channel);
            timeline.expect(secs(63), ClientState::Shutdown).await;
        })
        .await;
    }

    /// Disables its master when asked for an endpoint, and answers with a delay before the next
    struct DisablesWhenAsked(MasterChannel<SpawnedMaster>);

    impl ClientConnectionHandler for DisablesWhenAsked {
        fn endpoint_span_name(&self) -> String {
            "disables".to_string()
        }

        fn disconnected(&mut self, _: SocketAddr, _: Option<&str>) -> Duration {
            Duration::ZERO
        }

        fn next(&mut self) -> Result<ConnectionInfo, Duration> {
            self.0.disable();
            Err(secs(10))
        }
    }

    // catches a client that acts on its connection handler's answer without looking for a stop
    // the handler made as it answered: it would report a wait after a failed connect for a
    // channel that was disabled before it connected to anything
    #[tokio::test(start_paused = true)]
    async fn a_disable_made_by_the_connection_handler_reports_no_failed_connect() {
        watchdog(async {
            let (builder, channel) = MasterBuilder::<SpawnedMaster>::new(master_config());
            let (listener, mut timeline) = Timeline::new();
            let handler = Box::new(DisablesWhenAsked(channel.clone()));
            let client = TcpClient::with_handler(handler).listener(listener);
            tokio::spawn(builder.tcp_client(client).run());
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;
            timeline.expect(secs(0), ClientState::Disabled).await;

            tokio::time::sleep(secs(60)).await;
            timeline.assert_quiet();
        })
        .await;
    }

    // catches a disable that an enable made before the task looked cancels out, which would leave
    // the session running, and a stop the task never marks as seen, which would stop the next
    // session too
    #[tokio::test(start_paused = true)]
    async fn a_disable_then_an_enable_during_a_session_reports_disabled_and_reconnects() {
        watchdog(async {
            let peer = Peer::new().await;
            let (channel, mut timeline) = spawn_master(peer.endpoints(), strategy());
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;
            let mut first = accept(&peer.listener).await;
            timeline.expect(secs(0), ClientState::Connected).await;

            channel.disable();
            channel.enable();
            timeline.expect(secs(0), ClientState::Disabled).await;
            assert_closed(&mut first).await;
            timeline.expect(secs(0), ClientState::Connecting).await;
            let _second = accept(&peer.listener).await;
            timeline.expect(secs(0), ClientState::Connected).await;

            tokio::time::sleep(secs(60)).await;
            timeline.assert_quiet();
        })
        .await;
    }

    // catches a client that leaves the handles' queue unread while it connects: adding an
    // association would wait for the connection, and a READ made meanwhile would be held and sent
    // once the connection is up, long after its caller gave up on it. The first endpoint never
    // answers, and the second accepts once the first attempt times out
    #[tokio::test(start_paused = true)]
    async fn calls_made_during_a_connect_return_and_a_request_fails_without_being_sent_later() {
        watchdog(async {
            let peer = Peer::new().await;
            let endpoints = EndpointList::new(BLACK_HOLE.to_string())
                .add_endpoint(peer.listener.local_addr().unwrap().to_string())
                .connect_timeout(Period::from_secs(5));
            let (channel, mut timeline) = spawn_master(endpoints, strategy());
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;

            tokio::time::sleep(secs(1)).await;
            let association = channel
                .add_association(
                    EndpointAddress::try_new(OUTSTATION).unwrap(),
                    test_support::quiet(),
                    SpawnedMaster,
                )
                .await
                .unwrap();
            let read = association
                .read(ReadRequest::new().add_classes(Classes::class0()))
                .await;
            assert_eq!(
                read.map_err(|err| err.kind()),
                Err(TaskErrorKind::NoConnection)
            );
            assert_eq!(timeline.now(), secs(1));

            let mut stream = accept(&peer.listener).await;
            timeline.expect(secs(5), ClientState::Connected).await;
            // the association has no startup tasks, so the master has nothing to send
            let mut buffer = [0; 16];
            let sent = tokio::time::timeout(secs(60), stream.read(&mut buffer)).await;
            assert!(sent.is_err(), "the master sent {sent:?}");
        })
        .await;
    }

    /// What a [`GatedListener`] saw, in order
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum Seen {
        State(ClientState),
        /// the held callback returned
        Released(ClientState),
        /// a queued file read was aborted with an error of this kind
        Aborted(crate::master::FileErrorKind),
        /// when the final callback started, whether the queued request had already failed
        RequestFailed(bool),
    }

    type Log = Arc<Mutex<Vec<Seen>>>;

    /// The reply of a queued request, once the test has queued it
    type PendingRequest = Arc<Mutex<Option<oneshot::Receiver<Result<(), TaskError>>>>>;

    /// Records each state, and holds the callback for one state until the gate opens
    struct GatedListener {
        held: ClientState,
        entered: Option<oneshot::Sender<()>>,
        gate: Option<oneshot::Receiver<()>>,
        /// a request the final callback checks
        request: PendingRequest,
        log: Log,
    }

    impl Listener<ClientState> for GatedListener {
        fn update(&mut self, state: ClientState) -> MaybeAsync<()> {
            if state == ClientState::Shutdown {
                if let Some(mut request) = self.request.lock().unwrap().take() {
                    // the drain drops the request's promise, which closes its reply
                    let failed = request.try_recv() == Err(oneshot::error::TryRecvError::Closed);
                    self.log.lock().unwrap().push(Seen::RequestFailed(failed));
                }
            }
            self.log.lock().unwrap().push(Seen::State(state));
            if state != self.held {
                return MaybeAsync::ready(());
            }
            let entered = self.entered.take().unwrap();
            let gate = self.gate.take().unwrap();
            let log = self.log.clone();
            MaybeAsync::asynchronous(async move {
                entered.send(()).unwrap();
                gate.await.unwrap();
                log.lock().unwrap().push(Seen::Released(state));
            })
        }
    }

    /// A file reader that records how its read is aborted in `log`
    fn recording_reader(log: Log) -> AbortReader {
        AbortReader(Box::new(move |err| {
            log.lock().unwrap().push(Seen::Aborted(err.kind()))
        }))
    }

    struct Gated {
        channel: MasterChannel<SpawnedMaster>,
        entered: oneshot::Receiver<()>,
        open: oneshot::Sender<()>,
        request: PendingRequest,
        log: Log,
    }

    /// Spawn a master TCP client whose callback for `held` waits until [`Gated::open`] is sent
    fn spawn_gated_master(endpoints: EndpointList, held: ClientState) -> Gated {
        let (entered_tx, entered) = oneshot::channel();
        let (open, gate) = oneshot::channel();
        let request = Arc::new(Mutex::new(None));
        let log = Log::default();
        let listener = GatedListener {
            held,
            entered: Some(entered_tx),
            gate: Some(gate),
            request: request.clone(),
            log: log.clone(),
        };
        let channel = spawn_master_on(
            TcpClient::new(endpoints.connect_strategy(strategy())).listener(Box::new(listener)),
        );
        Gated {
            channel,
            entered,
            open,
            request,
            log,
        }
    }

    /// Wait for the final callback, then take everything the listener saw
    async fn seen_through_shutdown(log: &Log) -> Vec<Seen> {
        while !log
            .lock()
            .unwrap()
            .contains(&Seen::State(ClientState::Shutdown))
        {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        std::mem::take(&mut *log.lock().unwrap())
    }

    fn black_hole() -> EndpointList {
        EndpointList::new(BLACK_HOLE.to_string())
    }

    // catches an unraced connect, which never completes here, and one that reports a failed
    // connect on shutdown
    #[tokio::test(start_paused = true)]
    async fn shutdown_during_a_pending_connect_stops_at_once() {
        watchdog(async {
            let (channel, mut timeline) = spawn_master(black_hole(), strategy());
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;
            channel.shutdown();
            timeline.expect(secs(0), ClientState::Shutdown).await;
        })
        .await;
    }

    // catches a disabled master that reports `Disabled` before it checks for a shutdown requested
    // before it first ran
    #[tokio::test(start_paused = true)]
    async fn shutdown_before_a_disabled_master_runs_reports_only_shutdown() {
        watchdog(async {
            let (channel, mut timeline) = spawn_master(black_hole(), strategy());
            channel.shutdown();
            timeline.expect(secs(0), ClientState::Shutdown).await;
        })
        .await;
    }

    // catches a shutdown raced around listener callbacks, which would drop the pending one
    #[tokio::test(start_paused = true)]
    async fn shutdown_lets_a_pending_listener_callback_complete() {
        watchdog(async {
            let peer = Peer::new().await;
            let gated = spawn_gated_master(peer.endpoints(), ClientState::Connecting);
            gated.channel.enable();
            gated.entered.await.unwrap();
            gated.channel.shutdown();
            tokio::time::sleep(secs(1)).await;
            gated.open.send(()).unwrap();
            assert_eq!(
                seen_through_shutdown(&gated.log).await,
                [
                    Seen::State(ClientState::Disabled),
                    Seen::State(ClientState::Connecting),
                    Seen::Released(ClientState::Connecting),
                    Seen::State(ClientState::Shutdown),
                ]
            );
        })
        .await;
    }

    // catches a drain that runs after the final callback, or not at all: the requests are still
    // queued when the disabled master sees the shutdown
    #[tokio::test(start_paused = true)]
    async fn requests_queued_while_disabled_fail_before_the_final_callback() {
        watchdog(async {
            let gated = spawn_gated_master(black_hole(), ClientState::Disabled);
            gated.entered.await.unwrap();

            let association = AssociationHandle::new(
                EndpointAddress::try_new(OUTSTATION).unwrap(),
                gated.channel.inner().clone(),
            );
            let (promise, request) = Promise::one_shot();
            association
                .send_request(RequestMsg::Read(
                    ReadRequest::new().add_classes(Classes::class0()),
                    promise,
                ))
                .await
                .unwrap();
            *gated.request.lock().unwrap() = Some(request);
            let reader = recording_reader(gated.log.clone());
            association
                .read_file("f.txt", FileReadConfig::default(), reader, None)
                .await
                .unwrap();

            gated.channel.shutdown();
            gated.open.send(()).unwrap();
            assert_eq!(
                seen_through_shutdown(&gated.log).await,
                [
                    Seen::State(ClientState::Disabled),
                    Seen::Released(ClientState::Disabled),
                    Seen::Aborted(FileErrorKind::Task(TaskErrorKind::Shutdown)),
                    Seen::RequestFailed(true),
                    Seen::State(ClientState::Shutdown),
                ]
            );
        })
        .await;
    }

    // catches delivering queued messages after the last handle is dropped: the disabled master
    // would process the file read and report `NoConnection`
    #[tokio::test(start_paused = true)]
    async fn dropping_every_handle_aborts_a_file_read_queued_while_disabled() {
        watchdog(async {
            let (channel, mut timeline) = spawn_master(black_hole(), strategy());
            timeline.expect(secs(0), ClientState::Disabled).await;
            let association = channel
                .add_association(
                    EndpointAddress::try_new(OUTSTATION).unwrap(),
                    crate::util::test_support::quiet(),
                    SpawnedMaster,
                )
                .await
                .unwrap();
            let log = Log::default();
            association
                .read_file(
                    "f.txt",
                    FileReadConfig::default(),
                    recording_reader(log.clone()),
                    None,
                )
                .await
                .unwrap();
            drop(association);
            drop(channel);
            timeline.expect(secs(0), ClientState::Shutdown).await;
            assert_eq!(
                *log.lock().unwrap(),
                [Seen::Aborted(FileErrorKind::Task(TaskErrorKind::Shutdown))]
            );
        })
        .await;
    }

    // catches a queued message that holds a handle: the master would wait in the connect forever
    #[tokio::test(start_paused = true)]
    async fn a_cancelled_add_poll_does_not_keep_the_master_alive() {
        watchdog(async {
            let (channel, mut timeline) = spawn_master(black_hole(), strategy());
            timeline.expect(secs(0), ClientState::Disabled).await;
            channel.enable();
            timeline.expect(secs(0), ClientState::Connecting).await;

            let association = AssociationHandle::new(
                EndpointAddress::try_new(OUTSTATION).unwrap(),
                channel.inner().clone(),
            );
            drop(channel);
            let add_poll = association.add_poll(
                ReadRequest::new().add_classes(Classes::class0()),
                Period::from_secs(10),
            );
            // queued, then cancelled while the master is still connecting
            tokio::time::timeout(Duration::ZERO, add_poll)
                .await
                .unwrap_err();
            drop(association);
            timeline.expect(secs(0), ClientState::Shutdown).await;
        })
        .await;
    }

    #[cfg(feature = "enable-tls")]
    mod tls {
        use super::*;

        /// Spawn a TLS master, enable it, and accept its TCP connection without answering the
        /// ClientHello yet
        async fn connecting_tls_master(
            peer: &Peer,
        ) -> (
            MasterChannel<SpawnedMaster>,
            Timeline<ClientState>,
            tokio::net::TcpStream,
        ) {
            let (channel, mut states) = spawn_tls_master(peer.endpoints(), strategy());
            expect(&mut states, ClientState::Disabled).await;
            channel.enable();
            expect(&mut states, ClientState::Connecting).await;
            let stream = peer.accept().await;
            (channel, states, stream)
        }

        /// Read the start of the ClientHello: the handshake is underway
        async fn read_hello(stream: &mut tokio::net::TcpStream) {
            let mut hello = [0; 1];
            tokio::time::timeout(TIMEOUT, stream.read_exact(&mut hello))
                .await
                .unwrap()
                .unwrap();
        }

        /// The connection is closed: the end of the stream or a reset
        async fn assert_abandoned(mut stream: tokio::net::TcpStream) {
            let mut rest = Vec::new();
            let _closed: std::io::Result<usize> =
                tokio::time::timeout(secs(1), stream.read_to_end(&mut rest))
                    .await
                    .unwrap();
        }

        // The handshake has started when the disable arrives. Catches a stop raced around the TCP
        // connect alone, which would wait out the 5 second handshake timeout and report a failed
        // connect before `Disabled`, and a socket left open after the abandoned handshake.
        #[tokio::test]
        async fn disable_during_a_tls_handshake_stops_at_once_and_closes_the_connection() {
            watchdog(async {
                let peer = Peer::new().await;
                let (channel, mut states, mut stream) = connecting_tls_master(&peer).await;
                read_hello(&mut stream).await;
                channel.disable();
                expect(&mut states, ClientState::Disabled).await;
                assert_abandoned(stream).await;
            })
            .await;
        }

        // The handshake has started when the shutdown arrives. Catches a race around the TCP
        // connect alone, which would wait out the 5 second handshake timeout and report a failed
        // connect, and a socket left open after the abandoned handshake.
        #[tokio::test]
        async fn shutdown_during_a_tls_handshake_stops_at_once_and_closes_the_connection() {
            watchdog(async {
                let peer = Peer::new().await;
                let (channel, mut states, mut stream) = connecting_tls_master(&peer).await;
                read_hello(&mut stream).await;
                drop(channel);
                expect(&mut states, ClientState::Shutdown).await;
                assert_abandoned(stream).await;
            })
            .await;
        }
    }
}
