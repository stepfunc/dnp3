// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A master task over the real link and transport layers and mock physical I/O, for the tests of
//! what the Tokio driver adds to the core: frames, the order of its reads and writes, how a session
//! ends, and the configuration it installs

use std::time::Duration;

use tokio::task::JoinHandle;

use crate::app::{BufferSize, Shutdown, Timeout};
use crate::decode::DecodeLevel;
use crate::link::header::{ControlField, Header};
use crate::link::{test_data, EndpointAddress, LinkConfig, LinkErrorMode};
use crate::master::association::AssociationConfig;
use crate::master::session::task::MasterTask;
use crate::master::tests::harness::{AssocInfoEventQueue, TestApp};
use crate::master::{AssociationHandle, MasterChannel, MasterChannelConfig, MasterConfig};
use crate::phys::PhysLayer;
use crate::session::{Session, SessionSettings};
use crate::transport::real::reader::ReceiveConfig;
use crate::util::channel::DEFAULT_QUEUE_SIZE;
use crate::util::lifecycle::{Enabled, RunError, StopReason};

pub(crate) const MASTER: EndpointAddress = EndpointAddress::raw(1);
pub(crate) const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);
pub(crate) const OTHER: EndpointAddress = EndpointAddress::raw(2048);

// link control bytes sent by an outstation (DIR = 0)
pub(crate) const LINK_STATUS: u8 = 0x0B;
pub(crate) const REQUEST_LINK_STATUS: u8 = 0x49;

/// A data frame from an outstation to the master carrying one transport segment
pub(crate) fn segment(
    source: EndpointAddress,
    fir: bool,
    fin: bool,
    seq: u8,
    data: &[u8],
) -> Vec<u8> {
    let header = Header::unconfirmed_user_data(false, MASTER.wrap(), source.wrap());
    test_data::data_frame(header, test_data::segment(fir, fin, seq), data)
}

/// A whole fragment from the outstation in one segment
pub(crate) fn fragment(source: EndpointAddress, data: &[u8]) -> Vec<u8> {
    segment(source, true, true, 0, data)
}

pub(crate) fn header_only(source: EndpointAddress, control: u8) -> Vec<u8> {
    test_data::header_only(Header::new(
        ControlField::from(control),
        MASTER.wrap(),
        source.wrap(),
    ))
}

/// A whole fragment from the master to `destination` in one segment with transport sequence `seq`
fn request(destination: EndpointAddress, seq: u8, data: &[u8]) -> Vec<u8> {
    request_segment(destination, true, true, seq, data)
}

/// A data frame from the master to `destination` carrying one transport segment
pub(crate) fn request_segment(
    destination: EndpointAddress,
    fir: bool,
    fin: bool,
    seq: u8,
    data: &[u8],
) -> Vec<u8> {
    let header = Header::unconfirmed_user_data(true, destination.wrap(), MASTER.wrap());
    test_data::data_frame(header, test_data::segment(fir, fin, seq), data)
}

/// The master's protocol settings, with the smallest buffers
pub(crate) fn master_config() -> MasterConfig {
    MasterConfig::new(MASTER)
        .tx_buffer_size(BufferSize::min())
        .rx_buffer_size(BufferSize::min())
}

/// An association that runs no automatic tasks, and waits a second for each response
pub(crate) fn association_config() -> AssociationConfig {
    AssociationConfig {
        response_timeout: Timeout::from_secs(1).unwrap(),
        ..AssociationConfig::quiet()
    }
}

/// The master task, which keeps its associations from one connection to the next, with the waits
/// the connection code uses
type LinkTask = Session<MasterTask<TestApp>>;

/// A running session, which ends with why it ended and, unless the master shut down, the task to
/// run over another connection
pub(crate) type Running = JoinHandle<(RunError, Option<LinkTask>)>;

/// Run `task` over a new connection as the connection code does: first wait while communication is
/// disabled, then run a session, and finish the task for good if the master shut down
fn spawn_session(mut task: LinkTask) -> (sfio_tokio_mock_io::Handle, Running) {
    let (io, io_handle) = sfio_tokio_mock_io::mock();
    let session = tokio::spawn(async move {
        let mut io = PhysLayer::mock(io);
        let err = match task.wait_for_enabled().await {
            Ok(()) => task.run(&mut io, SessionSettings::default()).await,
            Err(Shutdown) => RunError::Stop(StopReason::Shutdown),
        };
        if err == RunError::Stop(StopReason::Shutdown) {
            task.finish().await;
            return (err, None);
        }
        (err, Some(task))
    });
    (io_handle, session)
}

/// A master running over the real link and transport layers, with one association to
/// [`OUTSTATION`]
pub(crate) struct LinkHarness {
    /// the connection the session runs over
    pub(crate) io: sfio_tokio_mock_io::Handle,
    pub(crate) master: MasterChannel<TestApp>,
    pub(crate) association: AssociationHandle<TestApp>,
    pub(crate) session: Running,
}

impl LinkHarness {
    pub(crate) async fn new() -> Self {
        Self::create(master_config(), LinkErrorMode::Discard, TestApp::new()).await
    }

    /// A harness whose association reports its tasks to the returned queue
    pub(crate) async fn reporting() -> (Self, AssocInfoEventQueue) {
        let app = TestApp::new();
        let events = app.assoc_events();
        let harness = Self::create(master_config(), LinkErrorMode::Discard, app).await;
        (harness, events)
    }

    /// A master with `config` whose link handles malformed frames as `error_mode` says, with an
    /// association whose application is `app`
    pub(crate) async fn create(
        config: MasterConfig,
        error_mode: LinkErrorMode,
        app: TestApp,
    ) -> Self {
        Self::spawn(config, error_mode, app, association_config()).await
    }

    /// A harness whose association has `association` as it is, including its response timeout,
    /// and whose application is `app`
    pub(crate) async fn with_association(association: AssociationConfig, app: TestApp) -> Self {
        Self::spawn(master_config(), LinkErrorMode::Discard, app, association).await
    }

    /// A master with `config` whose link handles malformed frames as `error_mode` says, with an
    /// association with `association` whose application is `app`
    async fn spawn(
        config: MasterConfig,
        error_mode: LinkErrorMode,
        app: TestApp,
        association: AssociationConfig,
    ) -> Self {
        let (master, rx) = MasterChannel::create(DEFAULT_QUEUE_SIZE);
        let task = MasterTask::new(
            Enabled::Yes,
            ReceiveConfig::stream(LinkConfig::stream(error_mode)),
            MasterChannelConfig::new(config).decode_level(DecodeLevel::nothing()),
            rx,
        );
        let (io, session) = spawn_session(Session::new(task));
        let association = master
            .add_association(OUTSTATION, association, app)
            .await
            .unwrap();
        Self {
            io,
            master,
            association,
            session,
        }
    }

    /// Wait for the session to end, then run the task it returns over a new connection, as the
    /// connection code does; returns why the session ended
    pub(crate) async fn respawn(&mut self) -> RunError {
        let (err, task) = (&mut self.session).await.unwrap();
        let task = task.expect("the master shut down");
        (self.io, self.session) = spawn_session(task);
        err
    }

    pub(crate) async fn pop_write(&mut self) -> Vec<u8> {
        match self.io.next_event().await {
            sfio_tokio_mock_io::Event::Write(data) => data,
            x => panic!("expected a write, but got: {x:?}"),
        }
    }

    /// Expect the master's next write to be `data` sent to [`OUTSTATION`] as one fragment in one
    /// frame with transport sequence `seq`
    pub(crate) async fn expect_request(&mut self, seq: u8, data: &[u8]) {
        assert_eq!(self.pop_write().await, request(OUTSTATION, seq, data));
    }

    /// The application data of the master's next write, which must be one fragment to
    /// `destination` in one frame
    pub(crate) async fn pop_request_to(&mut self, destination: EndpointAddress) -> Vec<u8> {
        let frame = self.pop_write().await;
        let (segment, data) = test_data::user_data(&frame).expect("a frame without data");
        assert_eq!(frame, request(destination, segment.seq.value(), &data));
        data
    }

    pub(crate) async fn read(&mut self, data: &[u8]) {
        self.io.read(data);
        assert_eq!(self.io.next_event().await, sfio_tokio_mock_io::Event::Read);
    }

    /// Nothing happens on the connection for `duration`
    pub(crate) async fn expect_silence_for(&mut self, duration: Duration) {
        let next = tokio::time::timeout(duration, self.io.next_event()).await;
        assert_eq!(next.ok(), None);
    }
}
