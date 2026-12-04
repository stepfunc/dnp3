// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! An outstation task over the real link and transport layers and mock physical I/O, for the
//! tests of what the Tokio driver adds to the core: frames, wakeups and the order of its reads and
//! writes

use std::sync::{Arc, Mutex};

use tokio::task::JoinHandle;

use crate::decode::DecodeLevel;
use crate::link::header::{AnyAddress, Header};
use crate::link::{test_data, LinkConfig};
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::DatabaseOwner;
use crate::outstation::session::task::{OutstationSetup, OutstationTask};
use crate::outstation::tests::harness::{
    default_database, empty_response, event_handlers, read_class_0, ApplicationData, Event,
    EventReceiver, MockOutstationApplication,
};
use crate::outstation::OutstationHandle;
use crate::phys::PhysLayer;
use crate::transport::RealTransport;
use crate::util::lifecycle::{Enabled, RunError};

/// the addresses in `get_default_config`
pub(crate) const OUTSTATION: u16 = 10;
pub(crate) const MASTER: u16 = 1;

/// a single-segment fragment in an unconfirmed user data frame
pub(crate) fn frame(
    from_master: bool,
    destination: u16,
    source: u16,
    transport_seq: u8,
    app: &[u8],
) -> Vec<u8> {
    let header = Header::unconfirmed_user_data(
        from_master,
        AnyAddress::from(destination),
        AnyAddress::from(source),
    );
    test_data::data_frame(header, test_data::segment(true, true, transport_seq), app)
}

/// a request frame from `source` to `destination`
pub(crate) fn request(destination: u16, source: u16, app: &[u8]) -> Vec<u8> {
    frame(true, destination, source, 0, app)
}

/// a request frame from the configured master to the outstation
pub(crate) fn from_master(app: &[u8]) -> Vec<u8> {
    request(OUTSTATION, MASTER, app)
}

/// An outstation running over the real link and transport layers
pub(crate) struct LinkHarness {
    pub(crate) io: sfio_tokio_mock_io::Handle,
    events: EventReceiver,
    pub(crate) handle: OutstationHandle,
    pub(crate) application_data: Arc<Mutex<ApplicationData>>,
    /// the transport sequence of the next frame the outstation writes
    tx_seq: u8,
    _session: JoinHandle<RunError>,
}

impl LinkHarness {
    pub(crate) fn new(config: OutstationConfig, level: DecodeLevel) -> Self {
        let (sender, events) = event_handlers();
        let (settings, application) = MockOutstationApplication::create(sender);
        let database = DatabaseOwner::new(default_database());
        let (setup, handle) = OutstationSetup::new(config, database, level);
        let mut task = OutstationTask::<_, RealTransport>::with_transport(
            Enabled::Yes,
            LinkConfig::test(),
            setup,
            application,
        );
        let (io, io_handle) = sfio_tokio_mock_io::mock();
        let session = tokio::spawn(async move {
            let mut io = PhysLayer::mock(io);
            task.run(&mut io).await
        });
        Self {
            io: io_handle,
            events,
            handle,
            application_data: settings.data,
            tx_seq: 0,
            _session: session,
        }
    }

    pub(crate) async fn send(&mut self, frame: &[u8]) {
        self.io.read(frame);
        assert_eq!(self.io.next_event().await, sfio_tokio_mock_io::Event::Read);
    }

    /// expect the outstation to write `app` to `destination` as its next frame
    pub(crate) async fn expect_response(&mut self, destination: u16, app: &[u8]) {
        let expected = frame(false, destination, OUTSTATION, self.tx_seq, app);
        self.tx_seq = self.tx_seq.wrapping_add(1) & 0x3F;
        assert_eq!(
            self.io.next_event().await,
            sfio_tokio_mock_io::Event::Write(expected)
        );
    }

    pub(crate) fn expect_nothing(&mut self) {
        assert_eq!(self.io.pop_event(), None);
        if let Some(x) = self.events.poll() {
            panic!("expected no events, but next event is: {x:?}")
        }
    }

    pub(crate) fn check_events(&mut self, expected: &[Event]) {
        for event in expected {
            assert_eq!(self.events.poll(), Some(*event));
        }
    }

    pub(crate) async fn send_dropped(&mut self, frame: &[u8]) {
        self.send(frame).await;
        self.expect_nothing();
    }

    /// a READ from the master is still answered normally, without anything left behind by the
    /// frames before it
    pub(crate) async fn probe(&mut self) {
        self.send(&from_master(&read_class_0(0))).await;
        self.expect_response(MASTER, &empty_response(0, 0)).await;
        self.expect_nothing();
    }
}
