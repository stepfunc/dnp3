// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::phys::Socket;

pub(crate) fn configure_no_delay<S: Socket>(value: bool, stream: &S) {
    if let Err(err) = stream.set_nodelay(value) {
        tracing::info!("Unable to set TCP_NODELAY to {}: {}", value, err);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_supplied_value_is_set_on_the_socket() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stream = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        for value in [false, true, false] {
            configure_no_delay(value, &stream);
            assert_eq!(stream.nodelay().unwrap(), value);
        }
    }
}
