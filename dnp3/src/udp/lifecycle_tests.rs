// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The bind, retry, disable and shutdown sequence of a UDP master and outstation
//!
//! UDP channels have no listener, so the tests observe whether the channel holds its local port
//! by trying to bind it, and whether its task is still running. [`reserve`] keeps other sockets
//! off the port, so a failed bind is the channel's socket. The master tests pause the clock;
//! the master has no associations, so its own retry wait is the only timer. With the clock paused,
//! the outstation's session fails and starts its retry wait before the clock moves.
//!
//! The tests of where datagrams are accepted from and sent to use the real clock, because the
//! socket modes are kernel behavior that only real sockets show.

use crate::util::test_support::quiet;
use std::net::SocketAddr;
use std::time::Duration;

use dnp3_core::outstation::OutstationTransport;
use tokio::net::UdpSocket;

use crate::app::{Period, RetryStrategy};
use crate::link::{EndpointAddress, LinkReadMode};
use crate::master::{
    AssociationHandle, Classes, MasterChannelConfig, MasterConfig, ReadRequest, UdpMasterBuilder,
    UdpMasterChannel,
};
use crate::outstation::database::{Database, DatabaseConfig, EventBufferConfig, SharedDatabase};
use crate::outstation::session::task::ChannelSetup;
use crate::outstation::{OutstationChannel, OutstationChannelConfig, OutstationConfig};
use crate::udp::factory::UdpFactory;
use crate::udp::task::UdpTask;
use crate::udp::{OutstationUdpConfig, UdpEndpoint, UdpSocketMode};
use crate::util::test_support::{null, NullApplication, NullHandler};
use crate::util::test_support::{
    outstation_builder, outstation_config, spawn_null_outstation, watchdog, MASTER_REPLY,
    MASTER_REQUEST, NULL_UNSOLICITED_HEADER, OUTSTATION_REPLY, OUTSTATION_REQUEST,
};

const fn secs(x: u64) -> Duration {
    Duration::from_secs(x)
}

const fn millis(x: u64) -> Duration {
    Duration::from_millis(x)
}

/// A free local address for the code under test, and a guard for the test to hold until it ends
///
/// On Linux, the address is on 127.0.0.2 and the guard holds the same port on 127.0.0.1. The guard
/// doesn't conflict with a bind to the address, but does with a bind of the port on 127.0.0.1,
/// 0.0.0.0 or a dual-stack `[::]`, and a bind to port 0 there never picks the port. So no other
/// socket, of this process or another, takes the address: a failed bind to it shows that the code
/// under test or the test holds it. Elsewhere 127.0.0.2 isn't always a local address, so the
/// address is on 127.0.0.1 with no guard, and another socket can take the port while nothing
/// holds it.
fn reserve() -> (SocketAddr, Option<std::net::UdpSocket>) {
    let guard = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = guard.local_addr().unwrap().port();
    if cfg!(target_os = "linux") {
        (SocketAddr::from(([127, 0, 0, 2], port)), Some(guard))
    } else {
        (SocketAddr::from(([127, 0, 0, 1], port)), None)
    }
}

/// Hold the address, so the code under test fails to bind it until the test drops the socket
fn hold(address: SocketAddr) -> std::net::UdpSocket {
    std::net::UdpSocket::bind(address).unwrap()
}

/// Whether something holds the address, found by trying to bind it
fn is_bound(address: SocketAddr) -> bool {
    std::net::UdpSocket::bind(address).is_err()
}

fn alive_tasks() -> usize {
    tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks()
}

/// Let the spawned task run whatever it can without waiting for the clock
async fn settle() {
    tokio::time::sleep(millis(1)).await;
}

/// A disabled master with no associations, bound to `address` and retrying a failed bind every
/// 2 seconds
fn spawn_master(address: SocketAddr) -> UdpMasterChannel<NullHandler> {
    spawn_master_with(
        address,
        RetryStrategy::new(Period::from_secs(2), Period::from_secs(2)),
    )
}

fn spawn_master_with(address: SocketAddr, retry: RetryStrategy) -> UdpMasterChannel<NullHandler> {
    let (builder, channel) = UdpMasterBuilder::<NullHandler>::new(master_config());
    let endpoint = UdpEndpoint::new(address).retry(retry);
    tokio::spawn(builder.udp(endpoint).run());
    channel
}

fn master_config() -> MasterChannelConfig {
    MasterChannelConfig::new(MasterConfig::new(EndpointAddress::try_new(1).unwrap()))
}

/// Request link status from the master as outstation 1024 and check the reply
async fn exchange_with_master(address: SocketAddr) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    socket.send_to(&OUTSTATION_REQUEST, address).await.unwrap();
    let mut buffer = [0; 64];
    let (count, source) = socket.recv_from(&mut buffer).await.unwrap();
    assert_eq!(
        (&buffer[..count], source),
        (MASTER_REPLY.as_slice(), address)
    );
}

#[tokio::test(start_paused = true)]
async fn master_binds_when_enabled_and_retries_a_failed_bind_after_the_delay() {
    watchdog(async {
        let (address, _guard) = reserve();
        let blocker = hold(address);
        let channel = spawn_master(address);
        // a disabled master doesn't bind: one that tried would fail against the blocker, and bind
        // when its retry delay ends, before the delay that the enable starts
        tokio::time::sleep(secs(1)).await;

        channel.enable();
        let enabled = tokio::time::Instant::now();
        settle().await;
        drop(blocker);

        tokio::time::sleep_until(enabled.checked_add(millis(1999)).unwrap()).await;
        assert!(!is_bound(address));
        tokio::time::sleep_until(enabled.checked_add(millis(2001)).unwrap()).await;
        assert!(is_bound(address));
        exchange_with_master(address).await;

        drop(channel);
        settle().await;
        assert!(!is_bound(address));
        assert_eq!(alive_tasks(), 0);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn master_disable_during_a_session_closes_the_socket_until_enabled() {
    watchdog(async {
        let (address, _guard) = reserve();
        let channel = spawn_master(address);
        channel.enable();
        settle().await;
        assert!(is_bound(address));

        channel.disable();
        settle().await;
        assert!(!is_bound(address));
        tokio::time::sleep(secs(10)).await;
        assert!(!is_bound(address));

        channel.enable();
        settle().await;
        assert!(is_bound(address));
        exchange_with_master(address).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn master_disable_during_a_retry_wait_skips_the_rest_of_the_delay() {
    watchdog(async {
        let (address, _guard) = reserve();
        let blocker = hold(address);
        let channel = spawn_master(address);
        channel.enable();
        settle().await;
        channel.disable();
        settle().await;
        drop(blocker);

        tokio::time::sleep(secs(10)).await;
        assert!(!is_bound(address));
        channel.enable();
        settle().await;
        assert!(is_bound(address));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn master_shutdown_during_a_retry_wait_ends_the_task_at_once() {
    watchdog(async {
        let (address, _guard) = reserve();
        let _blocker = hold(address);
        let channel = spawn_master(address);
        channel.enable();
        settle().await;
        assert_eq!(alive_tasks(), 1);
        drop(channel);
        settle().await;
        assert_eq!(alive_tasks(), 0);
    })
    .await;
}

fn spawn_outstation(local: SocketAddr, remote: SocketAddr) -> OutstationChannel {
    let udp_config = OutstationUdpConfig::new(local, remote)
        .socket_mode(UdpSocketMode::OneToMany)
        .retry(RetryStrategy::new(
            Period::from_secs(2),
            Period::from_secs(3),
        ));
    spawn_outstation_with(outstation_config(1024, 1), udp_config)
}

fn spawn_outstation_with(
    config: OutstationConfig,
    udp_config: OutstationUdpConfig,
) -> OutstationChannel {
    let (builder, handle, _) = outstation_builder(config);
    let task = builder.udp(udp_config);
    handle.enable();
    spawn_null_outstation(task);
    handle
}

// catches an outstation on UDP that starts enabled
#[tokio::test(start_paused = true)]
async fn outstation_binds_only_once_enabled() {
    watchdog(async {
        let (local, _guard) = reserve();
        let remote = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let udp_config = OutstationUdpConfig::new(local, remote.local_addr().unwrap());
        let (builder, handle, _) = outstation_builder(outstation_config(1024, 1));
        let task = builder.udp(udp_config);
        spawn_null_outstation(task);
        settle().await;
        assert!(!is_bound(local));

        handle.enable();
        settle().await;
        assert!(is_bound(local));
    })
    .await;
}

#[tokio::test]
async fn outstation_binds_at_once_and_sends_to_the_remote_endpoint() {
    let (local, _guard) = reserve();
    let remote = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let handle = spawn_outstation(local, remote.local_addr().unwrap());

    let mut buffer = [0; 64];
    let (count, source) = tokio::time::timeout(secs(5), remote.recv_from(&mut buffer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((count, source), (17, local));
    assert_eq!(buffer[..10], NULL_UNSOLICITED_HEADER);
    assert!(is_bound(local));

    drop(handle);
    tokio::time::timeout(secs(5), async {
        while alive_tasks() > 0 {
            tokio::time::sleep(millis(1)).await;
        }
    })
    .await
    .unwrap();
    assert!(!is_bound(local));
}

/// The transport of a connected socket has no address to send to, so on a bound socket the session
/// fails at its first write
#[tokio::test(start_paused = true)]
async fn outstation_closes_the_socket_before_waiting_to_retry_a_failed_session() {
    watchdog(async {
        let (local, _guard) = reserve();
        let (mut setup, handle) = ChannelSetup::new(OutstationChannelConfig::default());
        let database = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(0)));
        setup
            .add_outstation(
                outstation_config(1024, 1),
                SharedDatabase::new(database),
                NullApplication,
            )
            .unwrap();
        let session = setup.into_runner(OutstationTransport::connected_udp(LinkReadMode::Datagram));
        let retry = RetryStrategy::new(Period::from_secs(2), Period::from_secs(3));
        tokio::spawn(UdpTask::new(session, UdpFactory::Bound(local), retry).run());
        handle.enable();
        tokio::time::sleep(secs(1)).await;
        assert!(!is_bound(local));
        assert_eq!(alive_tasks(), 1);
        drop(handle);
    })
    .await;
}

/// A datagram larger than the read buffer doesn't end the session. Most platforms truncate it,
/// so the outstation answers the request at its start; Windows fails the read, so the outstation
/// discards all of it.
#[tokio::test]
async fn outstation_keeps_answering_after_an_oversized_datagram() {
    watchdog(async {
        let (local, _guard) = reserve();
        let master = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let _handle = spawn_outstation(local, master.local_addr().unwrap());
        let mut buffer = [0; 64];
        let (count, _) = master.recv_from(&mut buffer).await.unwrap();
        assert_eq!(
            (count, buffer.get(..10)),
            (17, Some(NULL_UNSOLICITED_HEADER.as_slice()))
        );

        // larger than the read buffer for the default fragment size
        let mut oversized = MASTER_REQUEST.to_vec();
        oversized.resize(4096, 0);
        master.send_to(&oversized, local).await.unwrap();
        master.send_to(&MASTER_REQUEST, local).await.unwrap();

        let replies = if cfg!(windows) { 1 } else { 2 };
        for _ in 0..replies {
            let (count, source) = master.recv_from(&mut buffer).await.unwrap();
            assert_eq!(
                (buffer.get(..count), source),
                (Some(OUTSTATION_REPLY.as_slice()), local)
            );
        }
    })
    .await;
}

/// A UDP master enabled and bound at `address`
async fn bound_master(address: SocketAddr) -> UdpMasterChannel<NullHandler> {
    let (builder, channel) = UdpMasterBuilder::<NullHandler>::new(master_config());
    channel.enable();
    tokio::spawn(builder.udp(UdpEndpoint::new(address)).run());
    while !is_bound(address) {
        tokio::time::sleep(millis(1)).await;
    }
    channel
}

/// Expect the master at `master` to reply to `count` requests for link status on `socket`, in
/// the case `case`
async fn expect_master_replies(socket: &UdpSocket, master: SocketAddr, count: usize, case: &str) {
    let mut buffer = [0; 64];
    for _ in 0..count {
        let (received, source) = socket.recv_from(&mut buffer).await.unwrap();
        assert_eq!(
            (&buffer[..received], source),
            (MASTER_REPLY.as_slice(), master),
            "{case}"
        );
    }
}

// catches a UDP session that replies to a frame at the address of an earlier datagram's sender,
// whether or not that datagram ended in part of a frame
#[tokio::test]
async fn master_replies_to_each_sender_of_a_request_at_its_address() {
    watchdog(async {
        let (master, _guard) = reserve();
        let _channel = bound_master(master).await;
        let rows: [(&str, &[u8]); 2] = [
            ("whole frames", &OUTSTATION_REQUEST),
            (
                "ending in part of a frame",
                &[OUTSTATION_REQUEST.as_slice(), &OUTSTATION_REQUEST[..4]].concat(),
            ),
        ];
        for (name, first_datagram) in rows {
            let first = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let second = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            first.send_to(first_datagram, master).await.unwrap();
            expect_master_replies(&first, master, 1, name).await;
            second.send_to(&OUTSTATION_REQUEST, master).await.unwrap();
            expect_master_replies(&second, master, 1, name).await;
            assert_nothing_received(first);
        }
    })
    .await;
}

// catches a UDP session that replies only to the first frame of a datagram, or sends the replies
// to the others elsewhere
#[tokio::test]
async fn master_replies_to_every_request_in_one_datagram_at_its_sender() {
    watchdog(async {
        let (master, _guard) = reserve();
        let _channel = bound_master(master).await;
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        socket
            .send_to(&[OUTSTATION_REQUEST, OUTSTATION_REQUEST].concat(), master)
            .await
            .unwrap();
        expect_master_replies(&socket, master, 2, "two requests").await;
    })
    .await;
}

/// Receive the null unsolicited response that the outstation at `outstation` sends when it starts
async fn expect_null_unsolicited(socket: &UdpSocket, outstation: SocketAddr) {
    let mut buffer = [0; 64];
    let (count, source) = socket.recv_from(&mut buffer).await.unwrap();
    assert_eq!(
        (count, buffer.get(..10), source),
        (17, Some(NULL_UNSOLICITED_HEADER.as_slice()), outstation)
    );
}

/// Request link status from the outstation at `outstation` as master 1 and check the reply
async fn exchange_with_outstation(socket: &UdpSocket, outstation: SocketAddr) {
    socket.send_to(&MASTER_REQUEST, outstation).await.unwrap();
    let mut buffer = [0; 64];
    let (count, source) = socket.recv_from(&mut buffer).await.unwrap();
    assert_eq!(
        (buffer.get(..count), source),
        (Some(OUTSTATION_REPLY.as_slice()), outstation)
    );
}

/// The socket has no datagram waiting
///
/// The outstation answers requests in order, and loopback delivers a datagram before its send
/// returns, so after the answer to a later request this shows that an earlier one wasn't answered.
fn assert_nothing_received(socket: UdpSocket) {
    let socket = socket.into_std().unwrap();
    let mut buffer = [0; 64];
    assert_eq!(
        socket.recv_from(&mut buffer).map_err(|err| err.kind()),
        Err(std::io::ErrorKind::WouldBlock)
    );
}

/// An outstation configured with the default socket mode answers only its remote endpoint
///
/// Catches a default of `OneToMany`, which would answer `other` too.
#[tokio::test]
async fn outstation_by_default_ignores_datagrams_from_other_addresses() {
    watchdog(async {
        let (local, _guard) = reserve();
        let master = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let other = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let udp_config = OutstationUdpConfig::new(local, master.local_addr().unwrap());
        let _handle = spawn_outstation_with(outstation_config(1024, 1), udp_config);
        expect_null_unsolicited(&master, local).await;

        other.send_to(&MASTER_REQUEST, local).await.unwrap();
        exchange_with_outstation(&master, local).await;
        assert_nothing_received(other);
    })
    .await;
}

#[tokio::test]
async fn one_to_many_outstation_answers_each_requester_at_its_address() {
    watchdog(async {
        let (local, _guard) = reserve();
        let remote = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let first = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let second = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let _handle = spawn_outstation(local, remote.local_addr().unwrap());
        expect_null_unsolicited(&remote, local).await;

        exchange_with_outstation(&first, local).await;
        exchange_with_outstation(&second, local).await;
        // the remote endpoint is only for unsolicited responses
        assert_nothing_received(remote);
    })
    .await;
}

// catches a fixed retry delay, and a back-off that a successful bind doesn't reset
#[tokio::test(start_paused = true)]
async fn master_backs_off_failed_binds_and_starts_over_after_one_succeeds() {
    watchdog(async {
        let (address, _guard) = reserve();
        let blocker = hold(address);
        let channel = spawn_master_with(
            address,
            RetryStrategy::new(Period::from_secs(1), Period::from_secs(4)),
        );
        channel.enable();
        let enabled = tokio::time::Instant::now();
        settle().await;

        // binds fail at 0, 1 and 3 seconds; the next try, at 7 seconds, finds the address free
        tokio::time::sleep_until(enabled.checked_add(millis(3001)).unwrap()).await;
        drop(blocker);
        tokio::time::sleep_until(enabled.checked_add(millis(6999)).unwrap()).await;
        assert!(!is_bound(address));
        tokio::time::sleep_until(enabled.checked_add(millis(7001)).unwrap()).await;
        assert!(is_bound(address));

        channel.disable();
        settle().await;
        let blocker = hold(address);
        channel.enable();
        let enabled = tokio::time::Instant::now();
        settle().await;
        drop(blocker);

        // the bind that succeeded reset the delay to its minimum
        tokio::time::sleep_until(enabled.checked_add(millis(999)).unwrap()).await;
        assert!(!is_bound(address));
        tokio::time::sleep_until(enabled.checked_add(millis(1001)).unwrap()).await;
        assert!(is_bound(address));
    })
    .await;
}

// catches an outstation that ignores the retry strategy of its UDP config, or that retries at a
// fixed delay instead of backing off
#[tokio::test(start_paused = true)]
async fn outstation_retries_failed_binds_as_its_config_says() {
    watchdog(async {
        let (local, _guard) = reserve();
        let blocker = hold(local);
        let remote = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let started = tokio::time::Instant::now();
        let _handle = spawn_outstation(local, remote.local_addr().unwrap());
        settle().await;

        // with 2 to 3 seconds, binds fail at 0 and 2 seconds and the next try, at 5 seconds, finds
        // the address free; the default 1 to 10 seconds would bind at 3, a fixed 2 seconds at 4
        tokio::time::sleep_until(started.checked_add(millis(2001)).unwrap()).await;
        drop(blocker);
        tokio::time::sleep_until(started.checked_add(millis(4999)).unwrap()).await;
        assert!(!is_bound(local));
        tokio::time::sleep_until(started.checked_add(millis(5001)).unwrap()).await;
        assert!(is_bound(local));
    })
    .await;
}

// catches an association added before the run that loses its destination
#[tokio::test]
async fn master_udp_association_added_before_the_run_reads_from_its_destination() {
    watchdog(async {
        let (master, _master_guard) = reserve();
        let (outstation, _outstation_guard) = reserve();
        let _outstation = spawn_quiet_outstation(outstation, master);

        let (mut builder, channel) = UdpMasterBuilder::<NullHandler>::new(master_config());
        channel.enable();
        let association = builder
            .add_association(
                EndpointAddress::try_new(1024).unwrap(),
                outstation,
                quiet(),
                null(),
            )
            .unwrap()
            .into_handle();
        tokio::spawn(builder.udp(UdpEndpoint::new(master)).run());
        assert_eq!(association.read(class0_read()).await, Ok(()));
    })
    .await;
}

/// Outstation 1024 at `local`, answering master 1 and sending no unsolicited responses
fn spawn_quiet_outstation(local: SocketAddr, master: SocketAddr) -> OutstationChannel {
    let config = outstation_config(1024, 1).support_unsolicited(false);
    spawn_outstation_with(config, OutstationUdpConfig::new(local, master))
}

/// An enabled master at `local` with a quiet association to outstation 1024 at `destination`
async fn spawn_associated_master(
    local: SocketAddr,
    destination: SocketAddr,
) -> (
    UdpMasterChannel<NullHandler>,
    AssociationHandle<NullHandler>,
) {
    let channel = spawn_master(local);
    channel.enable();
    let association = channel
        .add_association(
            EndpointAddress::try_new(1024).unwrap(),
            destination,
            quiet(),
            null(),
        )
        .await
        .unwrap();
    (channel, association)
}

fn class0_read() -> ReadRequest {
    ReadRequest::new().add_classes(Classes::class0())
}

#[tokio::test]
async fn master_udp_association_reads_from_its_destination() {
    watchdog(async {
        let (master, _master_guard) = reserve();
        let (outstation, _outstation_guard) = reserve();
        let _outstation = spawn_quiet_outstation(outstation, master);
        let (_channel, association) = spawn_associated_master(master, outstation).await;
        assert_eq!(association.read(class0_read()).await, Ok(()));
    })
    .await;
}

/// The master matches a solicited response by its link address alone, not by the address it came
/// from, so a response relayed from another port completes the request
#[tokio::test]
async fn master_udp_association_accepts_a_response_from_another_port() {
    watchdog(async {
        let (master, _master_guard) = reserve();
        let (outstation, _outstation_guard) = reserve();
        let destination = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let relay = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let _outstation = spawn_quiet_outstation(outstation, relay.local_addr().unwrap());
        let (_channel, association) =
            spawn_associated_master(master, destination.local_addr().unwrap()).await;

        let forward = async {
            let mut buffer = [0; 2048];
            let (count, source) = destination.recv_from(&mut buffer).await.unwrap();
            assert_eq!(source, master);
            relay.send_to(&buffer[..count], outstation).await.unwrap();
            let (count, source) = relay.recv_from(&mut buffer).await.unwrap();
            assert_eq!(source, outstation);
            relay.send_to(&buffer[..count], master).await.unwrap();
        };
        let ((), result) = tokio::join!(forward, association.read(class0_read()));
        assert_eq!(result, Ok(()));
    })
    .await;
}
