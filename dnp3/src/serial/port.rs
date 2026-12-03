// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use tokio_serial::SerialStream;

use crate::app::{Listener, NullListener, RetryStrategy};
use crate::serial::{PortState, SerialSettings};

/// A serial port, opened when the task runs and reopened after it fails
///
/// Masters and outstations both take one. A port that doesn't exist yet is retried until it
/// appears.
pub struct SerialPort {
    pub(crate) path: String,
    pub(crate) settings: SerialSettings,
    pub(crate) retry: RetryStrategy,
    pub(crate) listener: Box<dyn Listener<PortState>>,
}

impl std::fmt::Debug for SerialPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SerialPort")
            .field("path", &self.path)
            .field("settings", &self.settings)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

impl SerialPort {
    /// The port at `path`, such as `/dev/ttyS0` or `COM1`, with `settings`
    pub fn new(path: impl Into<String>, settings: SerialSettings) -> Self {
        Self {
            path: path.into(),
            settings,
            retry: RetryStrategy::default(),
            listener: NullListener::create(),
        }
    }

    /// Delays before reopening the port after it fails to open or fails while open (default:
    /// [`RetryStrategy::default`])
    #[must_use]
    pub fn retry(self, value: RetryStrategy) -> Self {
        Self {
            retry: value,
            ..self
        }
    }

    /// Receives the port's state (default: none)
    #[must_use]
    pub fn listener(self, value: Box<dyn Listener<PortState>>) -> Self {
        Self {
            listener: value,
            ..self
        }
    }

    /// Open the port now, so that a missing or busy port is reported before the task runs
    ///
    /// The task uses the open port for its first session, and reopens it by path after it fails.
    /// A task that starts disabled keeps the port open until it is first enabled. Dropping the
    /// task without running it closes the port.
    ///
    /// Call it inside a Tokio runtime with I/O enabled, which registers the port with its reactor.
    /// Outside a runtime it fails with [`std::io::ErrorKind::Other`]; in a runtime built without
    /// I/O, Tokio panics.
    pub fn open(self) -> std::io::Result<OpenSerialPort> {
        if tokio::runtime::Handle::try_current().is_err() {
            return Err(std::io::Error::other(
                "a serial port can only be opened inside a Tokio runtime",
            ));
        }
        let stream = crate::serial::open(&self.path, self.settings)?;
        Ok(OpenSerialPort { port: self, stream })
    }
}

/// A [`SerialPort`] already open, from [`SerialPort::open`]
pub struct OpenSerialPort {
    pub(crate) port: SerialPort,
    pub(crate) stream: SerialStream,
}

impl std::fmt::Debug for OpenSerialPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenSerialPort")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}
