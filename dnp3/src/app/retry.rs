// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{Period, RetryStrategy};

/// Parameterizes connection attempts
///
/// The default waits 1 second after the first failed attempt, doubling up to 10 seconds, and 1
/// second before reconnecting after a disconnect.
#[derive(Copy, Clone, Debug)]
pub struct ConnectStrategy {
    /// Delays between two connection attempts: the minimum, doubling up to the maximum
    pub(crate) connect_delay: RetryStrategy,
    /// Delay before attempting a connection after a disconnect
    pub(crate) reconnect_delay: Period,
}

impl ConnectStrategy {
    /// construct a `ConnectStrategy`
    ///
    /// `min_connect_delay` - Minimum delay between two connection attempts, doubles up to the maximum delay
    /// `max_connect_delay` - Maximum delay between two connection attempts
    /// `reconnect_delay` - Delay before attempting a connection after a disconnect
    ///
    /// If `min_connect_delay` is greater than `max_connect_delay`, the two are swapped.
    pub fn new(
        min_connect_delay: Period,
        max_connect_delay: Period,
        reconnect_delay: Period,
    ) -> Self {
        ConnectStrategy {
            connect_delay: RetryStrategy::new(min_connect_delay, max_connect_delay),
            reconnect_delay,
        }
    }
}

impl Default for ConnectStrategy {
    fn default() -> Self {
        Self::new(
            Period::from_secs(1),
            Period::from_secs(10),
            Period::from_secs(1),
        )
    }
}
