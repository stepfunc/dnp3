// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::{PhysAddr, PhysLayer, Socket};
use crate::decode::PhysDecodeLevel;
use crate::util::test_support::LINK_HEADER_LENGTH;

use std::future::Future;
use std::pin::pin;
use std::task::Poll;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use crate::util::test_support::tls::bounded_duplex;
use crate::util::test_support::{poll_once, MASTER_REPLY};

// a frame whose ciphertext doesn't fit the duplex
const FRAME: [u8; 292] = [0xAB; 292];

async fn with_timeout<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .expect("timed out")
}

#[tokio::test]
async fn write_all_alone_can_leave_ciphertext_buffered() {
    let (mut client, _server) = bounded_duplex().await;

    // the server isn't reading, yet the write completes immediately
    assert!(matches!(
        poll_once(pin!(client.write_all(&FRAME))),
        Poll::Ready(Ok(()))
    ));
    assert!(client.get_ref().1.wants_write());
}

// catches a frame write that ignores a failed flush, reporting a frame the peer never got as
// written
#[tokio::test]
async fn flushed_frame_write_fails_if_peer_closes_before_flush() {
    let (client, server) = bounded_duplex().await;
    let mut phys = DuplexStream::into_tls_phys(tokio_rustls::TlsStream::from(client));

    let mut write = pin!(phys.write_frame(&FRAME, PhysAddr::NONE, PhysDecodeLevel::Nothing));
    assert!(poll_once(write.as_mut()).is_pending());

    drop(server);

    assert!(with_timeout(write).await.is_err());
}

#[tokio::test]
async fn tls_over_a_duplex_flushes_writes_through_the_phys_layer() {
    let (mut client, mut server) = bounded_duplex().await;
    // ciphertext the server hasn't read fills the duplex
    assert!(matches!(
        poll_once(pin!(client.write_all(&FRAME))),
        Poll::Ready(Ok(()))
    ));
    let mut phys = DuplexStream::into_tls_phys(tokio_rustls::TlsStream::from(client));
    assert!(matches!(phys, PhysLayer::TlsDuplex(_)));

    // a frame whose ciphertext doesn't fit completes once the server has read all of it
    let mut received = [0; 2 * FRAME.len()];
    let (write_result, read_result) = with_timeout(async {
        tokio::join!(
            phys.write_frame(&FRAME, PhysAddr::NONE, PhysDecodeLevel::Nothing),
            server.read_exact(&mut received)
        )
    })
    .await;
    write_result.unwrap();
    read_result.unwrap();
    assert_eq!(received.as_slice(), [FRAME, FRAME].concat());

    // reads return the plaintext
    server.write_all(&MASTER_REPLY).await.unwrap();
    server.flush().await.unwrap();
    let mut buffer = [0; LINK_HEADER_LENGTH];
    let (count, addr) = with_timeout(phys.read(&mut buffer, PhysDecodeLevel::Nothing))
        .await
        .unwrap();
    assert_eq!(
        (count, addr, buffer),
        (MASTER_REPLY.len(), PhysAddr::NONE, MASTER_REPLY)
    );
}
