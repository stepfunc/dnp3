// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use dnp3_core::driver::PhysAddr;
use std::future::Future;
use std::io::ErrorKind;
use std::net::SocketAddr;

enum UdpType {
    /// socket is only bound, not connected, communicates 1 to many
    Bound(tokio::net::UdpSocket),
    /// socket is bound AND connected, communicates 1 to 1
    Connected(tokio::net::UdpSocket),
    /// behaves like a bound socket, with datagrams and send errors supplied by a test
    #[cfg(test)]
    Scripted(scripted::ScriptedSocket),
}

impl UdpLayer {
    pub(crate) async fn bind(local: SocketAddr) -> std::io::Result<Self> {
        let socket = tokio::net::UdpSocket::bind(local).await?;
        Ok(Self::bound(socket))
    }

    pub(crate) fn bound(socket: tokio::net::UdpSocket) -> Self {
        UdpLayer {
            inner: UdpType::Bound(socket),
        }
    }

    pub(crate) async fn connect(local: SocketAddr, remote: SocketAddr) -> std::io::Result<Self> {
        let socket = tokio::net::UdpSocket::bind(local).await?;
        socket.connect(remote).await?;
        Ok(UdpLayer {
            inner: UdpType::Connected(socket),
        })
    }
}

pub(crate) struct UdpLayer {
    inner: UdpType,
}

impl UdpType {
    pub(crate) async fn read(
        &mut self,
        buffer: &mut [u8],
    ) -> Result<(usize, PhysAddr), std::io::Error> {
        match self {
            Self::Bound(x) => x
                .recv_from(buffer)
                .await
                .map(|(x, s)| (x, PhysAddr::from(s))),
            Self::Connected(x) => x.recv(buffer).await.map(|x| (x, PhysAddr::NONE)),
            #[cfg(test)]
            Self::Scripted(x) => x.read(buffer).await,
        }
    }

    pub(crate) async fn write(
        &mut self,
        data: &[u8],
        addr: PhysAddr,
    ) -> Result<usize, std::io::Error> {
        match self {
            UdpType::Bound(s) => s.send_to(data, destination(addr)?).await,
            UdpType::Connected(s) => s.send(data).await,
            #[cfg(test)]
            UdpType::Scripted(s) => s.write(data, addr),
        }
    }

    fn is_bound(&self) -> bool {
        match self {
            UdpType::Bound(_) => true,
            UdpType::Connected(_) => false,
            #[cfg(test)]
            UdpType::Scripted(s) => s.is_bound(),
        }
    }

    /// Whether the bound socket can never send to `addr`, because it's of the other address family
    fn is_wrong_family(&self, addr: PhysAddr) -> bool {
        match self {
            UdpType::Bound(s) => match (s.local_addr(), addr.socket_addr()) {
                (Ok(SocketAddr::V4(_)), Some(SocketAddr::V6(_))) => true,
                (Ok(SocketAddr::V6(_)), Some(SocketAddr::V4(_))) => !IPV6_SOCKET_SENDS_TO_IPV4,
                _ => false,
            },
            UdpType::Connected(_) => false,
            #[cfg(test)]
            UdpType::Scripted(_) => false,
        }
    }

    /// Whether an error reports an ICMP error about an earlier datagram, rather than a failure of
    /// this read or write
    fn is_icmp_error(&self, err: &std::io::Error) -> bool {
        is_icmp_error(err) || (!self.is_bound() && is_connected_icmp_error(err))
    }

    /// Whether a read error reports an ICMP error about an earlier datagram. The read that
    /// reports one consumes it, so the next read waits for a datagram.
    fn is_icmp_read_error(&self, err: &std::io::Error) -> bool {
        self.is_icmp_error(err) || (!self.is_bound() && is_connected_icmp_read_error(err))
    }
}

fn destination(addr: PhysAddr) -> Result<SocketAddr, std::io::Error> {
    addr.socket_addr().ok_or_else(|| {
        std::io::Error::other("No destination specified for un-connected UDP socket")
    })
}

impl UdpLayer {
    pub(crate) async fn read(
        &mut self,
        buffer: &mut [u8],
    ) -> Result<(usize, PhysAddr), std::io::Error> {
        loop {
            match self.inner.read(buffer).await {
                // an empty datagram is a valid zero-length read, not the end of a stream
                Ok((0, _)) => tracing::debug!("Discarded empty UDP datagram"),
                // a bound socket can't send a reply to port 0
                Ok((_, source))
                    if let Some(source) = source.socket_addr()
                        && source.port() == 0 =>
                {
                    tracing::debug!("Discarded UDP datagram from port 0 of {}", source.ip())
                }
                Ok((count, source)) if count == buffer.len() => {
                    tracing::error!("UDP under-read w/ buffer size == {count}");
                    return Ok((count, source));
                }
                Ok(read) => return Ok(read),
                Err(err) if is_oversized_datagram(&err) => tracing::warn!(
                    "Discarded UDP datagram larger than the read buffer of {} bytes",
                    buffer.len()
                ),
                Err(err) if self.inner.is_icmp_read_error(&err) => {
                    tracing::warn!("Trapped ICMP error on UDP read: {}", err)
                }
                Err(err) => return Err(err),
            }
        }
    }

    // an `async fn` would add 56 bytes to the future of a master's session
    pub(crate) fn write_all<'a>(
        &'a mut self,
        data: &'a [u8],
        addr: PhysAddr,
    ) -> impl Future<Output = Result<(), std::io::Error>> + 'a {
        async move {
            let result = match self.inner.write(data, addr).await {
                // the error reports an earlier datagram, so this one wasn't sent yet
                Err(err) if self.inner.is_icmp_error(&err) => {
                    tracing::warn!("Trapped ICMP error on UDP write: {}", err);
                    self.inner.write(data, addr).await
                }
                result => result,
            };
            match result {
                Ok(count) if count < data.len() => tracing::error!("UDP under-write"),
                Ok(_) => (),
                // only the retry gets here, so this reports yet another earlier datagram
                Err(err) if self.inner.is_icmp_error(&err) => {
                    tracing::warn!("UDP datagram not sent after a second ICMP error: {}", err);
                }
                Err(err)
                    if self.inner.is_bound()
                        && (is_destination_error(&err) || self.inner.is_wrong_family(addr)) =>
                {
                    tracing::warn!("UDP datagram to {:?} not sent: {}", addr, err);
                }
                Err(err) => return Err(err),
            }
            Ok(())
        }
    }
}

/// The Windows error for an earlier datagram whose time to live expired, which std leaves
/// uncategorized
const WSAENETRESET: i32 = 10052;

/// An ICMP error reports that an earlier datagram wasn't delivered. Windows reports port
/// unreachable as a reset and an expired time to live as `WSAENETRESET`, and Linux reports port
/// unreachable as a refusal on a connected socket.
fn is_icmp_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused
    ) || (cfg!(windows) && err.raw_os_error() == Some(WSAENETRESET))
}

/// The error for an ICMP protocol unreachable (a parameter problem on the BSDs), which std leaves
/// uncategorized
#[cfg(unix)]
const ENOPROTOOPT: Option<i32> = Some(libc::ENOPROTOOPT);
#[cfg(not(unix))]
const ENOPROTOOPT: Option<i32> = None;

/// The errors for an ICMP fragmentation needed (`EMSGSIZE`), unknown host (`EHOSTDOWN`), isolated
/// host (`ENONET`, only on Linux) and parameter problem (`EPROTO`), which std leaves uncategorized
#[cfg(any(target_os = "linux", target_os = "android"))]
const ICMP_READ_ERRNOS: &[i32] = &[libc::EMSGSIZE, libc::EHOSTDOWN, libc::ENONET, libc::EPROTO];
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
const ICMP_READ_ERRNOS: &[i32] = &[libc::EMSGSIZE, libc::EHOSTDOWN, libc::EPROTO];
#[cfg(not(unix))]
const ICMP_READ_ERRNOS: &[i32] = &[];

/// The other ICMP errors a connected socket reports on its next read or write: an unreachable
/// host or network, including one that a firewall prohibits, or protocol. A bound socket doesn't
/// see these. On a write, an unreachable host or network can also mean there's no route to the
/// remote, which is handled the same way: the datagram is retried once, then lost.
fn is_connected_icmp_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable
    ) || (ENOPROTOOPT.is_some() && err.raw_os_error() == ENOPROTOOPT)
}

/// The ICMP errors that a connected socket's read also skips: fragmentation needed, an unknown or
/// isolated host, and a parameter problem. A write can report these for a local failure, such as
/// a datagram too large to send, so a write fails on them.
///
/// IPv6's prohibited destination arrives as a permission error, which isn't skipped: a host policy
/// that denies the read reports the same error on every read, which would spin the loop.
fn is_connected_icmp_read_error(err: &std::io::Error) -> bool {
    err.raw_os_error()
        .is_some_and(|code| ICMP_READ_ERRNOS.contains(&code))
}

/// The Windows error for a received datagram larger than the buffer, which it discards
const WSAEMSGSIZE: i32 = 10040;

/// A datagram too large for the read buffer. Windows fails the read without its length and
/// discards what didn't fit, while other platforms return the truncated length.
fn is_oversized_datagram(err: &std::io::Error) -> bool {
    cfg!(windows) && err.raw_os_error() == Some(WSAEMSGSIZE)
}

/// Linux also reports a send to port 0 as an invalid argument, which on other platforms means a
/// socket or programming error
const INVALID_INPUT_IS_DESTINATION: bool = cfg!(any(target_os = "linux", target_os = "android"));

/// Linux sends to an IPv4 address from an IPv6 socket that isn't limited to IPv6, and other
/// platforms refuse the address
const IPV6_SOCKET_SENDS_TO_IPV4: bool = cfg!(any(target_os = "linux", target_os = "android"));

/// A send error that a bound socket tolerates as the loss of one datagram, because the
/// destination can cause it: no route to it, a broadcast address, a firewall rule, or an address
/// that can't be sent to, such as port 0. It doesn't show that other destinations still work: a
/// firewall can deny every send, and on macOS an unavailable address also covers a bound address
/// that has gone away.
fn is_destination_error(err: &std::io::Error) -> bool {
    let kind = err.kind();
    matches!(
        kind,
        ErrorKind::AddrNotAvailable
            | ErrorKind::NetworkUnreachable
            | ErrorKind::HostUnreachable
            | ErrorKind::PermissionDenied
    ) || (INVALID_INPUT_IS_DESTINATION && kind == ErrorKind::InvalidInput)
}

#[cfg(test)]
mod scripted {
    use super::{destination, UdpLayer, UdpType};
    use crate::phys::PhysAddr;
    use std::collections::VecDeque;
    use std::io::ErrorKind;
    use std::net::SocketAddr;
    use tokio::sync::mpsc;

    pub(super) type Datagram = (Vec<u8>, SocketAddr);

    /// An error for a [`ScriptedSocket`] to return
    #[derive(Copy, Clone, Debug, PartialEq)]
    pub(super) enum Fault {
        Kind(ErrorKind),
        /// a platform error code
        Os(i32),
    }

    impl From<Fault> for std::io::Error {
        fn from(fault: Fault) -> Self {
            match fault {
                Fault::Kind(kind) => kind.into(),
                Fault::Os(code) => std::io::Error::from_raw_os_error(code),
            }
        }
    }

    /// A socket that receives the datagrams and errors a test supplies, and records the datagrams
    /// it sends
    ///
    /// Each send attempt first takes the next scripted error, if any are left. Without one, a
    /// send to port 0 fails with an invalid argument, as it does on Linux. A connected socket
    /// sends to its remote address, and reads datagrams without their source.
    pub(super) struct ScriptedSocket {
        received: mpsc::UnboundedReceiver<Result<Datagram, Fault>>,
        sent: mpsc::UnboundedSender<Datagram>,
        send_errors: VecDeque<Fault>,
        send_attempts: usize,
        connected: Option<SocketAddr>,
    }

    /// The test's side of a [`ScriptedSocket`]
    pub(super) struct Remote {
        pub(super) received: mpsc::UnboundedSender<Result<Datagram, Fault>>,
        pub(super) sent: mpsc::UnboundedReceiver<Datagram>,
    }

    impl UdpLayer {
        /// A layer on a scripted socket, connected to `connected` if it's set and bound otherwise
        pub(super) fn scripted(
            connected: Option<SocketAddr>,
            send_errors: &[Fault],
        ) -> (Self, Remote) {
            let (received_tx, received_rx) = mpsc::unbounded_channel();
            let (sent_tx, sent_rx) = mpsc::unbounded_channel();
            let socket = ScriptedSocket {
                received: received_rx,
                sent: sent_tx,
                send_errors: send_errors.iter().copied().collect(),
                send_attempts: 0,
                connected,
            };
            let layer = UdpLayer {
                inner: UdpType::Scripted(socket),
            };
            let remote = Remote {
                received: received_tx,
                sent: sent_rx,
            };
            (layer, remote)
        }

        /// The number of send attempts, and the number of scripted errors they didn't take
        pub(super) fn send_attempts(&self) -> (usize, usize) {
            match &self.inner {
                UdpType::Scripted(x) => (x.send_attempts, x.send_errors.len()),
                UdpType::Bound(_) | UdpType::Connected(_) => panic!("not a scripted socket"),
            }
        }
    }

    impl ScriptedSocket {
        pub(super) fn is_bound(&self) -> bool {
            self.connected.is_none()
        }

        pub(super) async fn read(
            &mut self,
            buffer: &mut [u8],
        ) -> std::io::Result<(usize, PhysAddr)> {
            let Some(received) = self.received.recv().await else {
                return std::future::pending().await;
            };
            let (data, source) = received?;
            let count = data.len().min(buffer.len());
            for (dest, src) in buffer.iter_mut().zip(&data) {
                *dest = *src;
            }
            let source = match self.connected {
                None => PhysAddr::from(source),
                Some(_) => PhysAddr::NONE,
            };
            Ok((count, source))
        }

        pub(super) fn write(&mut self, data: &[u8], addr: PhysAddr) -> std::io::Result<usize> {
            let destination = match self.connected {
                None => destination(addr)?,
                Some(remote) => remote,
            };
            self.send_attempts = self.send_attempts.saturating_add(1);
            if let Some(fault) = self.send_errors.pop_front() {
                return Err(fault.into());
            }
            if destination.port() == 0 {
                return Err(ErrorKind::InvalidInput.into());
            }
            // the test may have dropped its receiver
            drop(self.sent.send((data.to_vec(), destination)));
            Ok(data.len())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::scripted::{Datagram, Fault};
    use super::*;
    use crate::decode::PhysDecodeLevel;
    use crate::link::EndpointAddress;
    use crate::link::LinkReadMode;
    use crate::master::session::task::MasterRunner;
    use crate::master::MasterChannelConfig;
    use crate::phys::PhysLayer;
    use crate::util::test_support::{MASTER_REPLY, OUTSTATION_REQUEST};
    use dnp3_core::master::{Master, MasterSetup};
    use std::time::Duration;

    const LOCAL: &str = "127.0.0.1:0";

    const PEER: &str = "192.0.2.1:20000";
    const PEER_PORT_0: &str = "192.0.2.1:0";

    fn peer() -> SocketAddr {
        PEER.parse().unwrap()
    }

    const LINUX: bool = cfg!(any(target_os = "linux", target_os = "android"));
    const WINDOWS: bool = cfg!(target_os = "windows");

    /// The send errors that only lose the datagram on a bound socket on this platform
    fn destination_errors() -> Vec<ErrorKind> {
        let mut kinds = vec![
            ErrorKind::AddrNotAvailable,
            ErrorKind::NetworkUnreachable,
            ErrorKind::HostUnreachable,
            ErrorKind::PermissionDenied,
        ];
        if LINUX {
            kinds.push(ErrorKind::InvalidInput);
        }
        kinds
    }

    /// Send errors that end the session on this platform
    fn socket_errors() -> Vec<ErrorKind> {
        let mut kinds = vec![
            ErrorKind::Other,
            ErrorKind::Unsupported,
            ErrorKind::OutOfMemory,
            ErrorKind::BrokenPipe,
        ];
        if !LINUX {
            kinds.push(ErrorKind::InvalidInput);
        }
        kinds
    }

    fn faults(kinds: &[ErrorKind]) -> Vec<Fault> {
        kinds.iter().copied().map(Fault::Kind).collect()
    }

    /// What a connected socket does with an error from a read or a write
    #[derive(Copy, Clone, Debug, PartialEq)]
    enum Handling {
        /// a read skips it
        Skipped,
        /// a write sends the datagram again, once
        Retried,
        /// the read or write fails, which ends the session
        Failed,
    }

    /// An error, and how a connected socket handles it on a read and on a write
    #[derive(Copy, Clone, Debug, PartialEq)]
    struct ConnectedCase {
        fault: Fault,
        read: Handling,
        write: Handling,
    }

    /// An ICMP error, on a read or a write
    fn icmp(fault: Fault) -> ConnectedCase {
        ConnectedCase {
            fault,
            read: Handling::Skipped,
            write: Handling::Retried,
        }
    }

    /// An ICMP error on a read, which a write can also report for a local failure
    #[cfg(unix)]
    fn icmp_on_read(fault: Fault) -> ConnectedCase {
        ConnectedCase {
            fault,
            read: Handling::Skipped,
            write: Handling::Failed,
        }
    }

    /// An error that can persist, such as a host policy's denial, which a read would spin on
    fn fatal(fault: Fault) -> ConnectedCase {
        ConnectedCase {
            fault,
            read: Handling::Failed,
            write: Handling::Failed,
        }
    }

    /// The errors a connected socket handles differently from a bound one
    fn connected_cases() -> Vec<ConnectedCase> {
        let categorized = [
            icmp(Fault::Kind(ErrorKind::HostUnreachable)),
            icmp(Fault::Kind(ErrorKind::NetworkUnreachable)),
            fatal(Fault::Kind(ErrorKind::PermissionDenied)),
        ];
        [categorized.as_slice(), uncategorized_cases().as_slice()].concat()
    }

    /// The errors that std leaves uncategorized, with this target's numbers
    #[cfg(unix)]
    fn uncategorized_cases() -> Vec<ConnectedCase> {
        let common = [
            icmp(Fault::Os(libc::ENOPROTOOPT)),
            icmp_on_read(Fault::Os(libc::EMSGSIZE)),
            icmp_on_read(Fault::Os(libc::EHOSTDOWN)),
            icmp_on_read(Fault::Os(libc::EPROTO)),
            fatal(Fault::Os(libc::EACCES)),
            fatal(Fault::Os(libc::EPERM)),
        ];
        [common.as_slice(), linux_only_cases().as_slice()].concat()
    }

    #[cfg(not(unix))]
    fn uncategorized_cases() -> Vec<ConnectedCase> {
        Vec::new()
    }

    /// An isolated host, whose error only Linux defines
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn linux_only_cases() -> Vec<ConnectedCase> {
        vec![icmp_on_read(Fault::Os(libc::ENONET))]
    }

    #[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
    fn linux_only_cases() -> Vec<ConnectedCase> {
        Vec::new()
    }

    fn ttl_expired() -> std::io::Error {
        std::io::Error::from_raw_os_error(WSAENETRESET)
    }

    #[derive(Debug, PartialEq)]
    struct WriteOutcome {
        result: Result<(), ErrorKind>,
        /// send attempts, and scripted errors left over
        attempts: (usize, usize),
        sent: Vec<Datagram>,
    }

    impl WriteOutcome {
        fn new(result: Result<(), ErrorKind>, attempts: (usize, usize), sent: &[u8]) -> Self {
            Self {
                result,
                attempts,
                sent: if sent.is_empty() {
                    Vec::new()
                } else {
                    vec![(sent.to_vec(), peer())]
                },
            }
        }
    }

    /// Write to the peer from a bound socket
    async fn scripted_write(send_errors: &[ErrorKind], addr: PhysAddr) -> WriteOutcome {
        write_with(None, &faults(send_errors), addr).await
    }

    /// Write from a socket connected to the peer
    async fn connected_write(send_errors: &[Fault]) -> WriteOutcome {
        write_with(Some(peer()), send_errors, PhysAddr::NONE).await
    }

    async fn write_with(
        connected: Option<SocketAddr>,
        send_errors: &[Fault],
        addr: PhysAddr,
    ) -> WriteOutcome {
        let (mut layer, mut remote) = UdpLayer::scripted(connected, send_errors);
        let result = layer.write_all(&[1, 2, 3], addr).await;
        let mut sent = Vec::new();
        while let Ok(x) = remote.sent.try_recv() {
            sent.push(x);
        }
        WriteOutcome {
            result: result.map_err(|err| err.kind()),
            attempts: layer.send_attempts(),
            sent,
        }
    }

    #[tokio::test]
    async fn write_loses_a_datagram_its_destination_can_not_receive() {
        for kind in destination_errors() {
            assert_eq!(
                (kind, scripted_write(&[kind], PhysAddr::from(peer())).await),
                (kind, WriteOutcome::new(Ok(()), (1, 0), &[]))
            );
        }
    }

    #[tokio::test]
    async fn write_fails_on_a_socket_error() {
        for kind in socket_errors() {
            assert_eq!(
                (kind, scripted_write(&[kind], PhysAddr::from(peer())).await),
                (kind, WriteOutcome::new(Err(kind), (1, 0), &[]))
            );
        }
    }

    #[tokio::test]
    async fn write_retries_once_after_an_icmp_error() {
        for kind in [ErrorKind::ConnectionReset, ErrorKind::ConnectionRefused] {
            assert_eq!(
                (kind, scripted_write(&[kind], PhysAddr::from(peer())).await),
                (kind, WriteOutcome::new(Ok(()), (2, 0), &[1, 2, 3]))
            );
        }
    }

    #[tokio::test]
    async fn write_loses_a_datagram_whose_retry_its_destination_can_not_receive() {
        for kind in destination_errors() {
            let errors = [ErrorKind::ConnectionReset, kind];
            assert_eq!(
                (kind, scripted_write(&errors, PhysAddr::from(peer())).await),
                (kind, WriteOutcome::new(Ok(()), (2, 0), &[]))
            );
        }
    }

    #[tokio::test]
    async fn write_fails_on_a_socket_error_in_the_retry() {
        for kind in socket_errors() {
            let errors = [ErrorKind::ConnectionReset, kind];
            assert_eq!(
                (kind, scripted_write(&errors, PhysAddr::from(peer())).await),
                (kind, WriteOutcome::new(Err(kind), (2, 0), &[]))
            );
        }
    }

    #[tokio::test]
    async fn write_loses_a_datagram_after_a_second_icmp_error() {
        let errors = [ErrorKind::ConnectionReset; 3];
        assert_eq!(
            scripted_write(&errors, PhysAddr::from(peer())).await,
            WriteOutcome::new(Ok(()), (2, 1), &[])
        );
    }

    #[tokio::test]
    async fn write_without_a_destination_fails_on_a_bound_socket() {
        assert_eq!(
            scripted_write(&[], PhysAddr::NONE).await,
            WriteOutcome::new(Err(ErrorKind::Other), (0, 0), &[])
        );
    }

    /// A connected socket only sends to its remote, so these errors apply to every datagram
    #[tokio::test]
    async fn write_fails_on_a_destination_error_on_a_connected_socket() {
        let mut kinds = vec![ErrorKind::AddrNotAvailable, ErrorKind::PermissionDenied];
        if LINUX {
            kinds.push(ErrorKind::InvalidInput);
        }
        for kind in kinds {
            assert_eq!(
                (kind, connected_write(&[Fault::Kind(kind)]).await),
                (kind, WriteOutcome::new(Err(kind), (1, 0), &[]))
            );
        }
    }

    #[tokio::test]
    async fn write_retries_once_after_an_icmp_error_on_a_connected_socket() {
        assert_eq!(
            connected_write(&[Fault::Kind(ErrorKind::ConnectionRefused)]).await,
            WriteOutcome::new(Ok(()), (2, 0), &[1, 2, 3])
        );
    }

    /// Also how a connected socket with no route to its remote loses each datagram
    #[tokio::test]
    async fn write_loses_a_datagram_after_a_second_icmp_error_on_a_connected_socket() {
        let mut faults = vec![Fault::Kind(ErrorKind::ConnectionRefused)];
        faults.extend(
            connected_cases()
                .into_iter()
                .filter(|case| case.write == Handling::Retried)
                .map(|case| case.fault),
        );
        for fault in faults {
            assert_eq!(
                (fault, connected_write(&[fault; 3]).await),
                (fault, WriteOutcome::new(Ok(()), (2, 1), &[]))
            );
        }
    }

    /// Windows reports an expired time to live as WSAENETRESET, which is otherwise uncategorized
    #[tokio::test]
    async fn write_treats_wsaenetreset_as_an_icmp_error_only_on_windows() {
        for connected in [None, Some(peer())] {
            let addr = PhysAddr::from(peer());
            let once = write_with(connected, &[Fault::Os(WSAENETRESET)], addr).await;
            let thrice = write_with(connected, &[Fault::Os(WSAENETRESET); 3], addr).await;
            let expected = if WINDOWS {
                (
                    WriteOutcome::new(Ok(()), (2, 0), &[1, 2, 3]),
                    WriteOutcome::new(Ok(()), (2, 1), &[]),
                )
            } else {
                let kind = ttl_expired().kind();
                (
                    WriteOutcome::new(Err(kind), (1, 0), &[]),
                    WriteOutcome::new(Err(kind), (1, 2), &[]),
                )
            };
            assert_eq!(
                (connected, once, thrice),
                (connected, expected.0, expected.1)
            );
        }
    }

    /// The bytes read and their source
    type ReadDatagram = (Option<Vec<u8>>, PhysAddr);

    type ReadOutcome = Result<ReadDatagram, Option<i32>>;

    /// An error's kind and platform code, which tell apart errors std leaves uncategorized
    type ErrorId = (ErrorKind, Option<i32>);

    fn error_id(err: &std::io::Error) -> ErrorId {
        (err.kind(), err.raw_os_error())
    }

    /// Read from a bound socket whose first read fails with the platform error `code`, and whose
    /// next read receives a datagram from the peer
    async fn read_after_os_error(code: i32) -> ReadOutcome {
        read_after(None, Fault::Os(code))
            .await
            .map_err(|err| err.raw_os_error())
    }

    /// Read from a socket, connected to `connected` if it's set and bound otherwise, whose first
    /// read fails with `fault`, and whose next read receives a datagram from the peer
    async fn read_after(
        connected: Option<SocketAddr>,
        fault: Fault,
    ) -> std::io::Result<ReadDatagram> {
        let (mut layer, remote) = UdpLayer::scripted(connected, &[]);
        remote.received.send(Err(fault)).unwrap();
        remote.received.send(Ok((vec![2], peer()))).unwrap();

        let mut buffer = [0; 16];
        tokio::time::timeout(Duration::from_secs(1), layer.read(&mut buffer))
            .await
            .unwrap()
            .map(|(count, source)| (buffer.get(..count).map(<[u8]>::to_vec), source))
    }

    /// The datagram after the error on Windows, and the error elsewhere
    fn skipped_only_on_windows(code: i32) -> ReadOutcome {
        if WINDOWS {
            Ok((Some(vec![2]), PhysAddr::from(peer())))
        } else {
            Err(Some(code))
        }
    }

    #[tokio::test]
    async fn read_skips_wsaenetreset_only_on_windows() {
        assert_eq!(
            read_after_os_error(WSAENETRESET).await,
            skipped_only_on_windows(WSAENETRESET)
        );
    }

    /// Windows fails the read of a datagram larger than the buffer, which other platforms truncate
    #[tokio::test]
    async fn read_skips_wsaemsgsize_only_on_windows() {
        assert_eq!(
            read_after_os_error(WSAEMSGSIZE).await,
            skipped_only_on_windows(WSAEMSGSIZE)
        );
    }

    /// The datagrams fill the buffer, so this also catches checking for a full buffer before
    /// the port, which returns the datagram from port 0
    #[tokio::test]
    async fn read_skips_a_datagram_from_port_0() {
        let (mut layer, remote) = UdpLayer::scripted(None, &[]);
        let port_0 = PEER_PORT_0.parse().unwrap();
        remote.received.send(Ok((vec![1], port_0))).unwrap();
        remote.received.send(Ok((vec![2], peer()))).unwrap();

        let mut buffer = [0; 1];
        let (count, source) = tokio::time::timeout(Duration::from_secs(1), layer.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (buffer.get(..count), source),
            (Some([2].as_slice()), PhysAddr::from(peer()))
        );
    }

    /// A request for link status from port 0 is ignored, so the reply to it can't end the session
    #[tokio::test]
    async fn master_session_ignores_a_request_from_port_0_and_answers_the_next() {
        let (layer, mut remote) = UdpLayer::scripted(None, &[]);
        let phys = PhysLayer::udp(layer);
        let config = MasterChannelConfig::new(crate::master::MasterConfig::new(
            EndpointAddress::try_new(1).unwrap(),
        ));
        let (channel, rx) =
            crate::master::UdpMasterChannel::<crate::util::test_support::NullHandler>::create(
                &config,
            );
        channel.enable();
        let setup = MasterSetup::new();
        let core = Master::udp(&config.master, setup, LinkReadMode::Datagram);
        let mut session = MasterRunner::with_core(core, config.write_timeout, rx);

        let port_0 = PEER_PORT_0.parse().unwrap();
        remote
            .received
            .send(Ok((OUTSTATION_REQUEST.to_vec(), port_0)))
            .unwrap();
        remote
            .received
            .send(Ok((OUTSTATION_REQUEST.to_vec(), peer())))
            .unwrap();

        tokio::select! {
            err = session.run(phys, None) => panic!("the session ended: {err:?}"),
            sent = tokio::time::timeout(Duration::from_secs(1), remote.sent.recv()) => {
                assert_eq!(sent, Ok(Some((MASTER_REPLY.to_vec(), peer()))));
            }
        }
    }

    /// Linux reports a send to port 0 as an invalid argument
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn write_to_port_0_loses_the_datagram_and_the_socket_still_reads() {
        let socket = tokio::net::UdpSocket::bind(LOCAL).await.unwrap();
        let address = socket.local_addr().unwrap();
        let mut layer = UdpLayer::bound(socket);
        layer
            .write_all(
                &[1],
                PhysAddr::from("127.0.0.1:0".parse::<SocketAddr>().unwrap()),
            )
            .await
            .unwrap();

        let remote = tokio::net::UdpSocket::bind(LOCAL).await.unwrap();
        remote.send_to(&[2], address).await.unwrap();
        let mut buffer = [0; 16];
        let (count, source) = tokio::time::timeout(Duration::from_secs(1), layer.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (buffer.get(..count), source),
            (
                Some([2].as_slice()),
                PhysAddr::from(remote.local_addr().unwrap())
            )
        );
    }

    #[tokio::test]
    async fn write_to_an_ipv6_address_only_loses_the_datagram_on_an_ipv4_socket() {
        let mut layer = UdpLayer::bind(LOCAL.parse().unwrap()).await.unwrap();
        let remote: SocketAddr = "[::1]:20000".parse().unwrap();
        layer.write_all(&[1], PhysAddr::from(remote)).await.unwrap();
    }

    // catches an address of the socket's own family taken for the wrong family
    #[tokio::test]
    async fn write_too_large_for_a_datagram_fails_on_a_bound_socket() {
        let mut layer = UdpLayer::bind(LOCAL.parse().unwrap()).await.unwrap();
        let remote = tokio::net::UdpSocket::bind(LOCAL).await.unwrap();
        let destination = PhysAddr::from(remote.local_addr().unwrap());
        let result = layer.write_all(&vec![0; 65_536], destination).await;
        assert!(result.is_err());
    }

    // catches every IPv4 address taken for the wrong family on an IPv6 socket, which would drop the
    // datagram or hide a socket error
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn dual_stack_socket_reaches_an_ipv4_address_and_fails_on_a_socket_error() {
        let remote = tokio::net::UdpSocket::bind(LOCAL).await.unwrap();
        let address = remote.local_addr().unwrap();
        let dual_stack = std::net::UdpSocket::bind("[::]:0");
        if !dual_stack.is_ok_and(|x| x.connect(address).is_ok()) {
            // the host has no IPv6, or limits IPv6 sockets to it
            return;
        }

        let mut layer = UdpLayer::bind("[::]:0".parse().unwrap()).await.unwrap();
        let destination = PhysAddr::from(address);
        layer.write_all(&[1], destination).await.unwrap();
        let mut buffer = [0; 16];
        let received = tokio::time::timeout(Duration::from_secs(1), remote.recv(&mut buffer));
        let count = received.await.unwrap().unwrap();
        assert_eq!(buffer.get(..count), Some([1].as_slice()));

        let result = layer.write_all(&vec![0; 65_536], destination).await;
        assert!(result.is_err());
    }

    /// Connect a layer to a port that is closed once the layer has its own port, so they can't
    /// be the same, and check with a plain socket that sending to it raises an ICMP error
    async fn connected_to_closed_port() -> (UdpLayer, SocketAddr) {
        let remote = tokio::net::UdpSocket::bind(LOCAL).await.unwrap();
        let address = remote.local_addr().unwrap();
        let layer = UdpLayer::connect(LOCAL.parse().unwrap(), address)
            .await
            .unwrap();
        drop(remote);

        let probe = tokio::net::UdpSocket::bind(LOCAL).await.unwrap();
        probe.connect(address).await.unwrap();
        probe.send(&[0]).await.unwrap();
        let mut buffer = [0; 16];
        let err = tokio::time::timeout(Duration::from_secs(1), probe.recv(&mut buffer))
            .await
            .unwrap()
            .unwrap_err();
        assert!(is_icmp_error(&err), "unexpected error: {err}");

        (layer, address)
    }

    #[tokio::test]
    async fn read_ignores_a_refused_datagram() {
        let (mut layer, _) = connected_to_closed_port().await;
        layer.write_all(&[1], PhysAddr::NONE).await.unwrap();

        let mut buffer = [0; 16];
        let result =
            tokio::time::timeout(Duration::from_millis(200), layer.read(&mut buffer)).await;
        assert!(result.is_err(), "read should wait for data, got {result:?}");
    }

    /// The outcome of a read whose first try fails with `fault` and whose next receives `[2]`
    fn read_outcome(
        fault: Fault,
        read: Handling,
        source: PhysAddr,
    ) -> Result<ReadDatagram, ErrorId> {
        match read {
            Handling::Skipped => Ok((Some(vec![2]), source)),
            Handling::Retried | Handling::Failed => Err(error_id(&fault.into())),
        }
    }

    /// The outcome of a write of `[1, 2, 3]` whose first send fails with `fault`
    fn write_outcome(fault: Fault, write: Handling) -> WriteOutcome {
        match write {
            Handling::Retried => WriteOutcome::new(Ok(()), (2, 0), &[1, 2, 3]),
            Handling::Skipped | Handling::Failed => {
                WriteOutcome::new(Err(std::io::Error::from(fault).kind()), (1, 0), &[])
            }
        }
    }

    /// A connected socket reports an ICMP error about an earlier datagram on its next read or
    /// write. A read skips it, unless it can also come from a persistent cause; a write retries
    /// once, unless it can also come from a local failure. A bound socket doesn't get these, so
    /// its read still fails on them. Catches a connected read that ends the session on an ICMP
    /// error, one that spins on a permission error, a write that ignores a local failure, and a
    /// bound read that skips these errors.
    #[tokio::test]
    async fn connected_socket_skips_or_retries_each_icmp_error_and_fails_on_the_rest() {
        for case in connected_cases() {
            let fault = case.fault;
            let read = read_after(Some(peer()), fault)
                .await
                .map_err(|err| error_id(&err));
            let write = connected_write(&[fault]).await;
            let bound_read = read_after(None, fault).await.map_err(|err| error_id(&err));
            assert_eq!(
                (case, read, write, bound_read),
                (
                    case,
                    read_outcome(fault, case.read, PhysAddr::NONE),
                    write_outcome(fault, case.write),
                    read_outcome(fault, Handling::Failed, PhysAddr::from(peer())),
                )
            );
        }
    }

    #[tokio::test]
    async fn write_after_a_refused_datagram_is_sent() {
        let (mut layer, address) = connected_to_closed_port().await;
        layer.write_all(&[1], PhysAddr::NONE).await.unwrap();
        // the probe above saw its error by now, so this one has arrived too
        let remote = tokio::net::UdpSocket::bind(address).await.unwrap();
        layer.write_all(&[2], PhysAddr::NONE).await.unwrap();

        let mut buffer = [0; 16];
        let count = tokio::time::timeout(Duration::from_secs(1), remote.recv(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(buffer.get(..count), Some([2].as_slice()));
    }

    #[tokio::test]
    async fn read_skips_an_empty_datagram() {
        let socket = tokio::net::UdpSocket::bind(LOCAL).await.unwrap();
        let address = socket.local_addr().unwrap();
        let mut phys = PhysLayer::udp(UdpLayer::bound(socket));

        let remote = tokio::net::UdpSocket::bind(LOCAL).await.unwrap();
        remote.send_to(&[], address).await.unwrap();
        remote.send_to(&[1], address).await.unwrap();

        let mut buffer = [0; 16];
        let (count, source) = tokio::time::timeout(
            Duration::from_secs(1),
            phys.read(&mut buffer, PhysDecodeLevel::Nothing),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(buffer.get(..count), Some([1].as_slice()));
        assert_eq!(source, PhysAddr::from(remote.local_addr().unwrap()));
    }
}
