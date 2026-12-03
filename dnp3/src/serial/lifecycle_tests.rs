// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The open, retry, disable and shutdown sequence of a serial master and outstation
//!
//! Opening a port that doesn't exist works anywhere; the tests of a session open a pseudo-terminal
//! and only run on Linux, where reading a pseudo-terminal whose other side closed fails with EIO.
//! With the clock paused, a pending timer makes the clock jump ahead while a
//! task waits on the port, so the outstation's session timers can move the end of its session.
//! The outstation tests that exchange frames over the port therefore run on the real clock until
//! the exchange is done.

use std::time::Duration;

use crate::app::RetryStrategy;
use crate::link::EndpointAddress;
use crate::master::{MasterBuilder, MasterChannel, MasterChannelConfig, MasterConfig};
use crate::outstation::{DefaultControlHandler, OutstationHandle};
use crate::serial::{PortState, SerialSettings};
use crate::util::test_support::{
    outstation_config, watchdog, NullApplication, NullInformation, Timeline,
};

const MISSING_PORT: &str = "/path/that/does/not/exist/dnp3-test";

const fn secs(x: u64) -> Duration {
    Duration::from_secs(x)
}

fn spawn_outstation(path: &str, retry: RetryStrategy) -> (OutstationHandle, Timeline<PortState>) {
    let (listener, timeline) = Timeline::new();
    let handle = crate::serial::spawn_outstation_serial_2(
        path,
        SerialSettings::default(),
        outstation_config(1024, 1),
        retry,
        Box::new(NullApplication),
        Box::new(NullInformation),
        DefaultControlHandler::create(),
        listener,
    );
    (handle, timeline)
}

fn spawn_master(path: &str, retry_delay: Duration) -> (MasterChannel, Timeline<PortState>) {
    let (listener, timeline) = Timeline::new();
    let (builder, channel) = MasterBuilder::new(MasterChannelConfig::new(MasterConfig::new(
        EndpointAddress::try_new(1).unwrap(),
    )));
    let port = crate::serial::SerialPort::new(path, SerialSettings::default())
        .retry(RetryStrategy::new(retry_delay, retry_delay))
        .listener(listener);
    tokio::spawn(builder.serial(port).run());
    (channel, timeline)
}

#[tokio::test(start_paused = true)]
async fn outstation_retries_failed_opens_with_growing_delays_kept_across_a_disable() {
    watchdog(async {
        let (handle, mut timeline) =
            spawn_outstation(MISSING_PORT, RetryStrategy::new(secs(1), secs(4)));
        timeline.expect(secs(0), PortState::Wait(secs(1))).await;
        timeline.expect(secs(1), PortState::Wait(secs(2))).await;
        timeline.expect(secs(3), PortState::Wait(secs(4))).await;
        timeline.expect(secs(7), PortState::Wait(secs(4))).await;
        handle.disable().await.unwrap();
        timeline.expect(secs(7), PortState::Disabled).await;

        tokio::time::sleep(secs(10)).await;
        timeline.assert_quiet();
        handle.enable().await.unwrap();
        timeline.expect(secs(17), PortState::Wait(secs(4))).await;
        drop(handle);
        timeline.expect(secs(17), PortState::Shutdown).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn master_starts_disabled_and_retries_failed_opens_with_a_fixed_delay() {
    watchdog(async {
        let (channel, mut timeline) = spawn_master(MISSING_PORT, secs(2));
        timeline.expect(secs(0), PortState::Disabled).await;
        tokio::time::sleep(secs(5)).await;
        timeline.assert_quiet();
        channel.enable().await.unwrap();
        timeline.expect(secs(5), PortState::Wait(secs(2))).await;
        timeline.expect(secs(7), PortState::Wait(secs(2))).await;
        timeline.expect(secs(9), PortState::Wait(secs(2))).await;
        drop(channel);
        timeline.expect(secs(9), PortState::Shutdown).await;
    })
    .await;
}

#[cfg(target_os = "linux")]
mod pty {
    use super::*;
    use crate::app::Timeout;
    use crate::outstation::OutstationConfig;
    use crate::util::test_support::{
        MASTER_REPLY, MASTER_REQUEST, NULL_UNSOLICITED_HEADER, OUTSTATION_REPLY, OUTSTATION_REQUEST,
    };
    use std::path::PathBuf;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_serial::{SerialPort, SerialStream};

    /// A path in the temporary directory that is removed when dropped
    struct Link(PathBuf);

    impl Link {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("dnp3-{}-{}", std::process::id(), name));
            drop(std::fs::remove_file(&path));
            Self(path)
        }

        fn path(&self) -> &str {
            self.0.to_str().unwrap()
        }

        /// Point the link at a new pseudo-terminal, returning the controlling side
        fn connect(&self) -> SerialStream {
            let (controller, port) = SerialStream::pair().unwrap();
            std::os::unix::fs::symlink(port.name().unwrap(), &self.0).unwrap();
            controller
        }

        fn remove(&self) {
            std::fs::remove_file(&self.0).unwrap();
        }
    }

    impl Drop for Link {
        fn drop(&mut self) {
            drop(std::fs::remove_file(&self.0));
        }
    }

    /// The port side was closed, so reading the controlling side fails
    async fn assert_closed(controller: &mut SerialStream) {
        let mut buffer = [0; 16];
        assert_eq!(
            controller
                .read(&mut buffer)
                .await
                .map_err(|err| err.raw_os_error()),
            Err(Some(5)) // EIO
        );
    }

    /// The configuration of an outstation that doesn't repeat its null unsolicited response
    /// before the watchdog expires, and whose link status keep-alive is longer than the watchdog
    fn session_config() -> OutstationConfig {
        let mut config = outstation_config(1024, 1);
        config.confirm_timeout = Timeout::saturating(Timeout::MAX);
        config
    }

    /// Expect the null unsolicited response an outstation sends when its session starts, then
    /// request link status on the controlling side and expect the outstation's reply
    ///
    /// Run on the real clock: with the clock paused, it jumps to the unsolicited confirm timeout
    /// whenever the runtime waits on the port, so a repeated null unsolicited response can arrive
    /// in place of the reply.
    async fn exchange(controller: &mut SerialStream) {
        let mut unsolicited = [0; 17];
        controller.read_exact(&mut unsolicited).await.unwrap();
        assert_eq!(unsolicited[..10], NULL_UNSOLICITED_HEADER);
        controller.write_all(&MASTER_REQUEST).await.unwrap();
        let mut reply = [0; OUTSTATION_REPLY.len()];
        controller.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, OUTSTATION_REPLY);
    }

    #[tokio::test]
    async fn legacy_outstation_ends_with_its_session_without_reopening_the_port() {
        watchdog(async {
            let link = Link::new("legacy-outstation");
            let mut controller = link.connect();
            let handle = crate::serial::spawn_outstation_serial(
                link.path(),
                SerialSettings::default(),
                session_config(),
                Box::new(NullApplication),
                Box::new(NullInformation),
                DefaultControlHandler::create(),
            )
            .unwrap();
            exchange(&mut controller).await;
            tokio::time::pause();

            // end the session, and offer a new port at the same path
            drop(controller);
            link.remove();
            let mut next = link.connect();
            tokio::time::sleep(secs(10)).await;
            handle.enable().await.unwrap_err();
            assert_closed(&mut next).await;
        })
        .await;
    }

    #[cfg(feature = "unstable")]
    #[tokio::test]
    async fn opened_outstation_runs_until_its_session_ends() {
        watchdog(async {
            let link = Link::new("opened-outstation");
            let mut controller = link.connect();
            let (outstation, _handle) = crate::serial::SerialOutstation::new(
                session_config(),
                Box::new(NullApplication),
                Box::new(NullInformation),
                DefaultControlHandler::create(),
            );
            let task = outstation
                .open(link.path(), SerialSettings::default())
                .unwrap();
            let task = tokio::spawn(task.run());
            exchange(&mut controller).await;

            drop(controller);
            task.await.unwrap();
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn outstation_session_resets_the_back_off() {
        watchdog(async {
            let link = Link::new("outstation-back-off");
            let (handle, mut timeline) =
                spawn_outstation(link.path(), RetryStrategy::new(secs(1), secs(4)));
            timeline.expect(secs(0), PortState::Wait(secs(1))).await;
            timeline.expect(secs(1), PortState::Wait(secs(2))).await;
            timeline.expect(secs(3), PortState::Wait(secs(4))).await;

            let controller = link.connect();
            timeline.expect(secs(7), PortState::Open).await;
            // end the session, and remove the link before another pseudo-terminal can reuse its path
            drop(controller);
            link.remove();
            let at = timeline.expect_state(PortState::Wait(secs(1))).await;
            timeline
                .expect(at.saturating_add(secs(1)), PortState::Wait(secs(2)))
                .await;
            drop(handle);
            timeline
                .expect(at.saturating_add(secs(1)), PortState::Shutdown)
                .await;
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn master_session_ends_with_a_retry_wait() {
        watchdog(async {
            let link = Link::new("master-retry");
            let mut controller = link.connect();
            let (channel, mut timeline) = spawn_master(link.path(), secs(2));
            timeline.expect(secs(0), PortState::Disabled).await;
            channel.enable().await.unwrap();
            timeline.expect(secs(0), PortState::Open).await;

            drop(controller);
            link.remove();
            // A replacement is already available, so a failed open can't supply the retry wait.
            controller = link.connect();
            timeline.expect(secs(0), PortState::Wait(secs(2))).await;
            timeline.expect(secs(2), PortState::Open).await;
            drop(channel);
            timeline.expect(secs(2), PortState::Shutdown).await;
            assert_closed(&mut controller).await;
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn master_disable_during_a_session_closes_the_port_until_enabled() {
        watchdog(async {
            let link = Link::new("master-disable");
            let mut controller = link.connect();
            let (channel, mut timeline) = spawn_master(link.path(), secs(2));
            timeline.expect(secs(0), PortState::Disabled).await;
            channel.enable().await.unwrap();
            timeline.expect(secs(0), PortState::Open).await;
            channel.disable().await.unwrap();
            timeline.expect(secs(0), PortState::Disabled).await;
            assert_closed(&mut controller).await;

            tokio::time::sleep(secs(10)).await;
            timeline.assert_quiet();
            channel.enable().await.unwrap();
            timeline.expect(secs(10), PortState::Open).await;
            drop(channel);
            timeline.expect(secs(10), PortState::Shutdown).await;
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn master_disable_during_a_retry_wait_stops_at_once() {
        watchdog(async {
            let link = Link::new("master-disable-wait");
            let controller = link.connect();
            let (channel, mut timeline) = spawn_master(link.path(), secs(5));
            timeline.expect(secs(0), PortState::Disabled).await;
            channel.enable().await.unwrap();
            timeline.expect(secs(0), PortState::Open).await;
            drop(controller);
            link.remove();
            timeline.expect(secs(0), PortState::Wait(secs(5))).await;
            channel.disable().await.unwrap();
            timeline.expect(secs(0), PortState::Disabled).await;
            drop(channel);
            timeline.expect(secs(0), PortState::Shutdown).await;
        })
        .await;
    }

    /// Request link status as the outstation on the controlling side and expect the master's reply
    async fn exchange_with_master(controller: &mut SerialStream) {
        controller.write_all(&OUTSTATION_REQUEST).await.unwrap();
        let mut reply = [0; MASTER_REPLY.len()];
        controller.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, MASTER_REPLY);
    }

    /// The task of a master with no associations, on the port at `path` opened now
    fn opened_master(
        path: &str,
        enabled: bool,
    ) -> (
        crate::master::MasterTask,
        MasterChannel,
        Timeline<PortState>,
    ) {
        let (listener, timeline) = Timeline::new();
        let (task, channel) = opened_master_with(path, enabled, listener);
        (task, channel, timeline)
    }

    /// The task of a master with no associations, on the port at `path` opened now, reporting
    /// its port's states to `listener`
    fn opened_master_with(
        path: &str,
        enabled: bool,
        listener: Box<dyn crate::app::Listener<PortState>>,
    ) -> (crate::master::MasterTask, MasterChannel) {
        let port = crate::serial::SerialPort::new(path, SerialSettings::default())
            .retry(RetryStrategy::new(secs(1), secs(1)))
            .listener(listener)
            .open()
            .unwrap();
        let (mut builder, channel) = MasterBuilder::new(MasterChannelConfig::new(
            MasterConfig::new(EndpointAddress::try_new(1).unwrap()),
        ));
        if enabled {
            builder.enable();
        }
        (builder.open_serial(port), channel)
    }

    // catches a master that reopens the port by path instead of using the one opened, and one that
    // stops when that first session ends instead of reopening the port by path
    #[tokio::test]
    async fn master_on_an_opened_port_uses_it_then_reopens_the_path() {
        watchdog(async {
            let link = Link::new("opened-master");
            let mut controller = link.connect();
            let (task, _channel, mut timeline) = opened_master(link.path(), true);
            // only the descriptor already open reaches this pseudo-terminal now
            link.remove();
            tokio::spawn(task.run());
            timeline.expect_state(PortState::Open).await;
            exchange_with_master(&mut controller).await;

            drop(controller);
            let mut controller = link.connect();
            timeline.expect_state(PortState::Wait(secs(1))).await;
            timeline.expect_state(PortState::Open).await;
            exchange_with_master(&mut controller).await;
        })
        .await;
    }

    // catches a disabled master that closes the opened port, or opens the path once enabled
    #[tokio::test(start_paused = true)]
    async fn disabled_master_keeps_its_opened_port_until_enabled() {
        watchdog(async {
            let link = Link::new("opened-master-disabled");
            let mut controller = link.connect();
            let (task, channel, mut timeline) = opened_master(link.path(), false);
            link.remove();
            tokio::spawn(task.run());
            timeline.expect(secs(0), PortState::Disabled).await;

            tokio::time::sleep(secs(10)).await;
            timeline.assert_quiet();
            channel.enable().await.unwrap();
            timeline.expect(secs(10), PortState::Open).await;
            tokio::time::resume();
            exchange_with_master(&mut controller).await;
        })
        .await;
    }

    // catches an opened port that outlives the task that never ran
    #[tokio::test]
    async fn dropping_a_master_task_that_never_ran_closes_its_opened_port() {
        watchdog(async {
            let link = Link::new("opened-master-dropped");
            let mut controller = link.connect();
            let (task, _channel, _timeline) = opened_master(link.path(), true);
            drop(task);
            assert_closed(&mut controller).await;
        })
        .await;
    }

    /// Reports the shutdown of the port, then holds the shutdown until released
    struct ShutdownGate {
        shutdown: Option<tokio::sync::oneshot::Sender<()>>,
        release: Option<tokio::sync::oneshot::Receiver<()>>,
    }

    impl crate::app::Listener<PortState> for ShutdownGate {
        fn update(&mut self, value: PortState) -> crate::app::MaybeAsync<()> {
            if value != PortState::Shutdown {
                return crate::app::MaybeAsync::ready(());
            }
            if let Some(shutdown) = self.shutdown.take() {
                shutdown.send(()).unwrap();
            }
            let release = self.release.take();
            crate::app::MaybeAsync::asynchronous(async move {
                if let Some(release) = release {
                    drop(release.await);
                }
            })
        }
    }

    // catches an opened port, never used because the master was never enabled, that stays open
    // until after the listener hears of the shutdown
    #[tokio::test]
    async fn a_never_enabled_master_closes_its_opened_port_before_reporting_its_shutdown() {
        watchdog(async {
            let link = Link::new("opened-master-shutdown");
            let mut controller = link.connect();
            let (shutdown_tx, shutdown) = tokio::sync::oneshot::channel();
            let (release, release_rx) = tokio::sync::oneshot::channel();
            let gate = ShutdownGate {
                shutdown: Some(shutdown_tx),
                release: Some(release_rx),
            };
            let (task, channel) = opened_master_with(link.path(), false, Box::new(gate));
            let run = tokio::spawn(task.run());

            channel.shutdown();
            shutdown.await.unwrap();
            assert_closed(&mut controller).await;
            release.send(()).unwrap();
            run.await.unwrap();
        })
        .await;
    }

    // catches an open outside a runtime that panics instead of failing
    #[test]
    fn opening_a_port_outside_a_runtime_fails() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        let link = Link::new("open-outside-runtime");
        let _controller = {
            let _context = runtime.enter();
            link.connect()
        };
        let err = crate::serial::SerialPort::new(link.path(), SerialSettings::default())
            .open()
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Other);
    }
}
