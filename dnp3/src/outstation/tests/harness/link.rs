// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! An outstation task over mock physical I/O, for the tests of what the Tokio driver adds to the
//! core: frames, wakeups, the order of its reads and writes, and what a dropped connection leaves
//! for the next one

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dnp3_core::driver::IoFault;
use dnp3_core::outstation::database::Database;
use dnp3_core::outstation::OutstationTransport;
use tokio::task::JoinHandle;

use super::application::{Event, EventReceiver, RecordingApplication};
use crate::decode::DecodeLevel;
use crate::link::{EndpointAddress, LinkErrorMode};
use crate::outstation::database::{DatabaseConfig, EventBufferConfig, SharedDatabase};
use crate::outstation::session::task::{ChannelSetup, OutstationRunner};
use crate::outstation::{OutstationChannelConfig, OutstationConfig, OutstationHandle};
use crate::phys::PhysLayer;
use crate::session::RoleSession;
use crate::util::lifecycle::RunError;
use crate::util::test_support::{
    segment_frame, transport_header, MASTER_USER_DATA, OUTSTATION_USER_DATA,
};

/// the addresses of [`config`]
pub(crate) const OUTSTATION: u16 = 10;
pub(crate) const MASTER: u16 = 1;

/// The configuration of the tests' outstation, with broadcast processing on
pub(crate) fn config() -> OutstationConfig {
    OutstationConfig::new(EndpointAddress::try_new(OUTSTATION).unwrap())
        .master_address(EndpointAddress::try_new(MASTER).unwrap())
        .process_broadcast(true)
}

/// A single-segment fragment in unconfirmed user data with link control `control`
fn frame(control: u8, destination: u16, source: u16, transport_seq: u8, app: &[u8]) -> Vec<u8> {
    segment_frame(
        control,
        destination,
        source,
        transport_header(true, true, transport_seq),
        app,
    )
}

/// a request frame from the master to the outstation
pub(crate) fn from_master(app: &[u8]) -> Vec<u8> {
    frame(MASTER_USER_DATA, OUTSTATION, MASTER, 0, app)
}

/// The outstation task, which keeps its database and application from one connection to the next
pub(crate) type LinkTask = OutstationRunner<RecordingApplication>;

/// A running session, which ends with the task and why the session ended
type Session = JoinHandle<(LinkTask, RunError)>;

/// Run `task` over a new connection
fn spawn_session(mut task: LinkTask) -> (sfio_tokio_mock_io::Handle, Session) {
    let (io, io_handle) = sfio_tokio_mock_io::mock();
    let session = tokio::spawn(async move {
        let io = PhysLayer::mock(io);
        let err = task.run(io).await;
        (task, err)
    });
    (io_handle, session)
}

/// An outstation running over mock I/O, with a recording application and a database that keeps 5
/// events of each class
pub(crate) struct LinkHarness {
    /// the connection the session runs over
    pub(crate) io: sfio_tokio_mock_io::Handle,
    events: EventReceiver,
    pub(crate) handle: OutstationHandle,
    /// how long each control callback takes
    pub(crate) control_delay: Arc<Mutex<Option<Duration>>>,
    /// the transport sequence of the next frame the outstation writes
    tx_seq: u8,
    session: Session,
}

impl LinkHarness {
    pub(crate) fn new(config: OutstationConfig, level: DecodeLevel) -> Self {
        Self::with_channel(
            OutstationChannelConfig::default().decode_level(level),
            config,
        )
    }

    /// The outstation `config` describes on a channel with `channel`'s settings
    pub(crate) fn with_channel(channel: OutstationChannelConfig, config: OutstationConfig) -> Self {
        let (application, control_delay, events) = RecordingApplication::create();
        let database = SharedDatabase::new(Database::new(DatabaseConfig::new(
            EventBufferConfig::all_classes(5),
        )));
        let (mut setup, channel) = ChannelSetup::new(channel);
        setup
            .add_outstation(config, database.clone(), application)
            .unwrap();
        channel.enable();
        let handle = OutstationHandle::new(database, channel);
        let task = setup.into_runner(OutstationTransport::stream(LinkErrorMode::Close));
        let (io, session) = spawn_session(task);
        Self {
            io,
            events,
            handle,
            control_delay,
            tx_seq: 0,
            session,
        }
    }

    /// Drop the connection with a reset, and expect the session to end with that error, having
    /// written nothing the test didn't examine. The task it returns, with its database, can run
    /// over a new connection with [`Self::reconnect`]
    pub(crate) async fn drop_link(&mut self) -> LinkTask {
        let reset = std::io::ErrorKind::ConnectionReset;
        self.io.read_error(reset);
        let (task, err) = (&mut self.session).await.expect("the session panicked");
        assert_eq!(err, RunError::Io(IoFault::from(reset)));
        // the mock reports the read error it returned as a write error
        assert_eq!(
            self.io.pop_event(),
            Some(sfio_tokio_mock_io::Event::WriteErr)
        );
        assert_eq!(self.io.pop_event(), None);
        task
    }

    /// Run `task` over a new connection, as a server does for the master's next connection. The
    /// transport numbers the outstation's frames from 0 again
    pub(crate) fn reconnect(&mut self, task: LinkTask) {
        (self.io, self.session) = spawn_session(task);
        self.tx_seq = 0;
    }

    pub(crate) async fn send(&mut self, frame: &[u8]) {
        self.io.read(frame);
        assert_eq!(self.io.next_event().await, sfio_tokio_mock_io::Event::Read);
    }

    /// expect the outstation to write `app` to the master as its next frame
    pub(crate) async fn expect_response(&mut self, app: &[u8]) {
        let expected = frame(OUTSTATION_USER_DATA, MASTER, OUTSTATION, self.tx_seq, app);
        self.tx_seq = self.tx_seq.wrapping_add(1) & 0x3F;
        assert_eq!(
            self.io.next_event().await,
            sfio_tokio_mock_io::Event::Write(expected)
        );
    }

    /// The outstation wrote nothing and made no callback that the test didn't examine
    pub(crate) fn expect_nothing(&mut self) {
        assert_eq!(self.io.pop_event(), None);
        self.events.check_no_events();
    }

    pub(crate) fn check_events(&mut self, expected: &[Event]) {
        self.events.check_events(expected);
    }
}
