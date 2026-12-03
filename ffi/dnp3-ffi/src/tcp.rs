// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::sync::atomic::{AtomicBool, Ordering};

/// Whether the TCP clients created after this point set `TCP_NODELAY`, which the bindings turn off
/// for every client at once
static CLIENT_NO_DELAY: AtomicBool = AtomicBool::new(true);

pub(crate) fn client_no_delay() -> bool {
    CLIENT_NO_DELAY.load(Ordering::Relaxed)
}

pub(crate) fn disable_client_tcp_no_delay() {
    CLIENT_NO_DELAY.store(false, Ordering::Relaxed);
}

/// Whether the servers created after this point set `TCP_NODELAY` on accepted connections
static SERVER_NO_DELAY: AtomicBool = AtomicBool::new(true);

pub(crate) fn server_no_delay() -> bool {
    SERVER_NO_DELAY.load(Ordering::Relaxed)
}

pub(crate) fn disable_server_tcp_no_delay() {
    SERVER_NO_DELAY.store(false, Ordering::Relaxed);
    // the outstation server still reads the library's own setting
    dnp3::tcp::disable_server_tcp_no_delay();
}
