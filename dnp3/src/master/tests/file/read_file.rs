// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! File and directory reads through the handles: a reader holding a block, shutdown and a dropped
//! master while it does, and the arguments the handles pass on

use std::num::NonZeroUsize;
use std::pin::pin;
use std::time::Duration;

use tokio::spawn;
use tokio::sync::oneshot;

use crate::app::Shutdown;
use crate::master::tests::harness::link::{endpoint, fragment, LinkHarness, OUTSTATION};
use crate::master::tests::harness::requests::{
    close_request, file_status_response, file_transport_response, open_request, read_block_request,
    AUTH_REQUEST,
};
use crate::master::tests::harness::{ReaderEvent, RecordingReader, TestApp, TestFileReader};
use crate::master::{
    AssociationHandle, FileCredentials, FileErrorKind, FileReadConfig, MasterChannel,
    MasterChannelConfig, MasterConfig, TaskError,
};
use crate::util::lifecycle::{RunError, StopReason};
use crate::util::test_support::{poll_once, watchdog};

const HANDLE: u32 = 0xDEADCAFE;

/// Blocks of up to 256 bytes, and a file of up to 8
fn read_config() -> FileReadConfig {
    FileReadConfig::new().max_block_size(256).max_file_size(8)
}

/// [`read_config`] with a file of up to 3 bytes, less than the first block
fn short_config() -> FileReadConfig {
    read_config().max_file_size(3)
}

fn credentials() -> FileCredentials {
    FileCredentials::new("user", "pass")
}

fn read_request(seq: u8, block: u32) -> Vec<u8> {
    read_block_request(seq, HANDLE, block)
}

/// The file is open, with 8 bytes and blocks of up to 128
fn open_response(seq: u8) -> Vec<u8> {
    file_status_response(seq, HANDLE, 8, 128, 0)
}

/// The error the requests and readers of a master that shuts down get
fn shutdown() -> TaskError {
    Shutdown::default().into()
}

// catches a block callback that isn't awaited before the next request: the master would ask for
// the next block while the reader still handles the last one
#[tokio::test(start_paused = true)]
async fn the_next_block_waits_for_the_reader_to_handle_the_last_one() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let (reader, release) = start_held_read(&mut harness).await;
        hold_first_block(&mut harness, &reader).await;

        // held past the response timeout, the master writes nothing and doesn't fail the read
        harness.expect_silence_for(Duration::from_secs(5)).await;
        assert_eq!(reader.pop(), []);

        release.send(()).unwrap();
        harness.expect_request(2, &read_request(2, 1)).await;
        assert_eq!(reader.pop(), [ReaderEvent::Block(0, b"abcd".to_vec())]);
    })
    .await;
}

// catches a shutdown that drops the callback in progress, or that tells the reader twice how the
// read ended
#[tokio::test(start_paused = true)]
async fn a_shutdown_while_the_reader_holds_a_block_aborts_the_read_once_the_block_is_handled() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let (reader, release) = start_held_read(&mut harness).await;
        hold_first_block(&mut harness, &reader).await;

        harness.master.shutdown();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!harness.session.is_finished());

        release.send(()).unwrap();
        let (err, task) = (&mut harness.session).await.unwrap();
        assert_eq!(err, RunError::Stop(StopReason::Shutdown));
        assert!(task.is_none());
        assert_eq!(
            reader.pop(),
            [
                ReaderEvent::Block(0, b"abcd".to_vec()),
                ReaderEvent::Aborted(shutdown().into())
            ]
        );
    })
    .await;
}

// catches a read dropped with the master's task that never tells the reader it ended, or tells it
// twice
#[tokio::test(start_paused = true)]
async fn dropping_the_master_while_the_reader_holds_a_block_aborts_the_read_once() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let (reader, release) = start_held_read(&mut harness).await;
        hold_first_block(&mut harness, &reader).await;

        abort(&mut harness).await;
        assert_eq!(reader.pop(), [ReaderEvent::Aborted(shutdown().into())]);
        drop(release);
    })
    .await;
}

// catches a handle or driver that drops the credentials of a file or directory read, which would
// open the file without authenticating first. On the Tokio driver, since the tests above give the
// core the credentials directly
#[tokio::test(start_paused = true)]
async fn file_and_directory_reads_through_the_handle_authenticate_first() {
    watchdog(async {
        for directory in [false, true] {
            let mut harness = LinkHarness::new().await;
            let association = harness.association.clone();
            // a directory read waits for its reply, so it runs as a task of its own
            let _read = spawn(async move {
                if directory {
                    let config = FileReadConfig::default();
                    let _entries = association
                        .read_directory("f.txt", config, Some(credentials()))
                        .await;
                } else {
                    let reader = RecordingReader::default().into();
                    association
                        .read_file("f.txt", read_config(), reader, Some(credentials()))
                        .await
                        .unwrap();
                }
            });
            harness.expect_request(0, AUTH_REQUEST).await;
        }
    })
    .await;
}

// catches a handle or driver that replaces only the caller's maximum file size of a file or a
// directory read: the OPEN, which carries the block size, would still match, but a block past the
// limit would be read. On the Tokio driver, since the tests above give the core the limits directly
#[tokio::test(start_paused = true)]
async fn file_and_directory_reads_through_the_handle_keep_the_maximum_file_size() {
    watchdog(async {
        let config = short_config();
        for directory in [false, true] {
            let mut harness = LinkHarness::new().await;
            let association = harness.association.clone();
            let reader = RecordingReader::default();
            let file_reader = reader.clone().into();
            // a directory read waits for its reply, so it runs as a task of its own
            let read = spawn(async move {
                if directory {
                    let config = FileReadConfig::default()
                        .max_block_size(256)
                        .max_file_size(3);
                    let entries = association.read_directory("f.txt", config, None).await;
                    Some(entries.map(|entries| entries.len()))
                } else {
                    association
                        .read_file("f.txt", config, file_reader, None)
                        .await
                        .unwrap();
                    None
                }
            });

            harness.expect_request(0, &open_request(0, 0)).await;
            harness.read(&fragment(OUTSTATION, &open_response(0))).await;
            harness.expect_request(1, &read_request(1, 0)).await;
            harness
                .read(&fragment(
                    OUTSTATION,
                    &file_transport_response(1, HANDLE, 0, b"data"),
                ))
                .await;
            harness.expect_request(2, &close_request(2, HANDLE)).await;

            // the kind of this error has no detail
            let exceeded = FileErrorKind::MaxLengthExceeded;
            let returned = read
                .await
                .unwrap()
                .map(|entries| entries.map_err(|err| err.kind()));
            let told: Vec<_> = reader
                .pop()
                .into_iter()
                .map(|event| match event {
                    ReaderEvent::Aborted(err) => Err(err.kind()),
                    event => Ok(event),
                })
                .collect();
            let (expected_told, expected_returned) = if directory {
                (vec![], Some(Err(exceeded)))
            } else {
                (vec![Ok(ReaderEvent::Opened(8)), Err(exceeded)], None)
            };
            assert_eq!(told, expected_told, "directory {directory}");
            assert_eq!(returned, expected_returned, "directory {directory}");
        }
    })
    .await;
}

// catches a directory read whose configuration's default size limit is a file read's, none, so a
// listing, which is collected whole before it's parsed, could grow until memory runs out
#[tokio::test(start_paused = true)]
async fn a_directory_read_with_the_default_limit_fails_a_listing_over_2048_bytes() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        let association = harness.association.clone();
        let read = spawn(async move {
            // the block size the OPEN of the request helpers asks for; the size limit is the default
            let config = FileReadConfig::default().max_block_size(256);
            let entries = association.read_directory("f.txt", config, None).await;
            entries
                .map(|entries| entries.len())
                .map_err(|err| err.kind())
        });

        harness.expect_request(0, &open_request(0, 0)).await;
        harness.read(&fragment(OUTSTATION, &open_response(0))).await;
        // blocks of 200 bytes: the eleventh takes the listing past 2048 bytes
        for block in 0..11_u8 {
            let seq = block.checked_add(1).unwrap();
            harness
                .expect_request(seq, &read_request(seq, block.into()))
                .await;
            let data = file_transport_response(seq, HANDLE, block.into(), &[0; 200]);
            harness.read(&fragment(OUTSTATION, &data)).await;
        }
        harness.expect_request(12, &close_request(12, HANDLE)).await;
        assert_eq!(read.await.unwrap(), Err(FileErrorKind::MaxLengthExceeded));
    })
    .await;
}

// catches a read request that a stopped master drops without telling the reader
#[tokio::test(start_paused = true)]
async fn file_read_requested_after_the_master_stops_aborts_the_reader_once() {
    watchdog(async {
        let mut harness = LinkHarness::new().await;
        abort(&mut harness).await;

        // the request is dropped unsent, with the reader
        let reader = RecordingReader::default();
        let result = harness
            .association
            .read_file(
                "f.txt",
                FileReadConfig::default(),
                reader.clone().into(),
                None,
            )
            .await;
        assert_eq!(result, Err(Shutdown::default()));
        assert_eq!(reader.pop(), [ReaderEvent::Aborted(shutdown().into())]);
    })
    .await;
}

// catches a file read whose message is built only once the queue has room: a call cancelled while
// it waits for room would drop the reader untold
#[tokio::test]
async fn file_read_cancelled_while_waiting_for_room_aborts_the_reader_once() {
    watchdog(async {
        let config = MasterChannelConfig::new(MasterConfig::new(endpoint(1)))
            .request_queue_size(NonZeroUsize::MIN);
        let (channel, _receiver) = MasterChannel::<TestApp>::create(&config);
        // takes the queue's only slot
        channel
            .remove_association(endpoint(OUTSTATION))
            .await
            .unwrap();
        let association = AssociationHandle::new(endpoint(OUTSTATION), channel);
        let reader = RecordingReader::default();
        {
            let config = FileReadConfig::default();
            let read = pin!(association.read_file("f.txt", config, reader.clone().into(), None));
            assert!(poll_once(read).is_pending());
        }
        assert_eq!(reader.pop(), [ReaderEvent::Aborted(shutdown().into())]);
    })
    .await;
}

/// Abort the session's Tokio task, which drops the master's task as dropping the runtime would
async fn abort(harness: &mut LinkHarness) {
    harness.session.abort();
    let ended = (&mut harness.session).await;
    assert_eq!(ended.err().map(|err| err.is_cancelled()), Some(true));
}

/// Start a read over `harness` whose reader holds the first block it receives until the returned
/// sender sends
async fn start_held_read(harness: &mut LinkHarness) -> (RecordingReader, oneshot::Sender<()>) {
    let reader = RecordingReader::default();
    let (release, held) = oneshot::channel();
    let held = TestFileReader::Held(reader.clone(), Some(held));
    harness
        .association
        .read_file("f.txt", read_config(), held, None)
        .await
        .unwrap();
    (reader, release)
}

/// Open the file and deliver its first block, which the reader holds
async fn hold_first_block(harness: &mut LinkHarness, reader: &RecordingReader) {
    harness.expect_request(0, &open_request(0, 0)).await;
    harness.read(&fragment(OUTSTATION, &open_response(0))).await;
    harness.expect_request(1, &read_request(1, 0)).await;
    assert_eq!(reader.pop(), [ReaderEvent::Opened(8)]);
    harness
        .read(&fragment(
            OUTSTATION,
            &file_transport_response(1, HANDLE, 0, b"abcd"),
        ))
        .await;
}
