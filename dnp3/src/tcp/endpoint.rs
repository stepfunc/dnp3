// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use thiserror::Error;
#[cfg(not(test))]
use tokio::net::lookup_host;

#[cfg(test)]
use crate::tcp::client::lookup_host;

/// The host and port that a client connects to
///
/// The host is an IP address or a DNS name, and a name is looked up at each connection attempt. A
/// [`SocketAddr`] converts into an endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    host: Host,
}

/// The host given to [`Endpoint::new`] is empty, or contains a `:` and isn't an IPv6 address
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("invalid host '{host}': expected an IP address or a DNS name, without a port or brackets")]
pub struct InvalidEndpoint {
    host: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Host {
    /// a DNS name and the port
    Dns(String, u16),
    /// an address with its port, and an IPv6 address's scope, without which a link-local one can't be
    /// reached
    Addr(SocketAddr),
}

impl Endpoint {
    /// Create an endpoint from a host, which is an IP address or a DNS name, and a port
    ///
    /// An IPv6 address is written without brackets, and can have a scope, as in `fe80::1%eth0`. This
    /// fails if the host is empty, or if it contains a `:` and isn't an IPv6 address, such as a host
    /// with a port. It doesn't check that a name exists: a lookup that fails is a failed
    /// connection attempt, which the client retries.
    pub fn new(host: &str, port: u16) -> Result<Self, InvalidEndpoint> {
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Ok(SocketAddr::new(ip, port).into());
        }
        if host.is_empty() || (host.contains(':') && !is_scoped_ipv6(host)) {
            return Err(InvalidEndpoint {
                host: host.to_owned(),
            });
        }
        Ok(Self {
            host: Host::Dns(host.to_owned(), port),
        })
    }

    /// The host's name without the port, or `None` if it's an address that needs no lookup
    pub(crate) fn host_name(&self) -> Option<&str> {
        match &self.host {
            Host::Dns(name, _) => Some(name),
            Host::Addr(_) => None,
        }
    }

    /// The addresses of the host, at least one, in the order to try them. They are looked up for a
    /// DNS name.
    pub(crate) async fn resolve(&self) -> std::io::Result<Vec<SocketAddr>> {
        let (name, port) = match &self.host {
            Host::Dns(name, port) => (name.as_str(), *port),
            Host::Addr(x) => return Ok(vec![*x]),
        };
        let addrs: Vec<SocketAddr> = lookup_host((name, port)).await?.collect();
        if addrs.is_empty() {
            return Err(std::io::Error::other("the name has no addresses"));
        }
        Ok(addrs)
    }
}

/// Whether `host` is an IPv6 address with a scope, which `IpAddr` doesn't parse. The OS looks up the
/// scope, which can be the name of an interface, like a DNS name.
fn is_scoped_ipv6(host: &str) -> bool {
    host.split_once('%').is_some_and(|(address, scope)| {
        address.parse::<Ipv6Addr>().is_ok() && !scope.is_empty() && !scope.contains(':')
    })
}

impl From<SocketAddr> for Endpoint {
    fn from(x: SocketAddr) -> Self {
        Self {
            host: Host::Addr(x),
        }
    }
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match &self.host {
            // an IPv6 address with a scope
            Host::Dns(name, port) if name.contains(':') => write!(f, "[{name}]:{port}"),
            Host::Dns(name, port) => write!(f, "{name}:{port}"),
            // puts an IPv6 address in brackets
            Host::Addr(x) => write!(f, "{x}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddrV6;

    use super::*;

    fn name(host: &str) -> Result<Endpoint, InvalidEndpoint> {
        Ok(Endpoint {
            host: Host::Dns(host.to_owned(), 20000),
        })
    }

    fn refused(host: &str) -> Result<Endpoint, InvalidEndpoint> {
        Err(InvalidEndpoint {
            host: host.to_owned(),
        })
    }

    // catches a scope that is dropped, refused or displayed without brackets when it's in the text of a
    // host. Only a numeric scope resolves on every machine.
    #[tokio::test]
    async fn a_host_keeps_its_scope() {
        let link_local = "fe80::1".parse().unwrap();
        let addr = SocketAddr::V6(SocketAddrV6::new(link_local, 20000, 0, 3));
        let endpoint = Endpoint::new("fe80::1%3", 20000).unwrap();
        assert_eq!(endpoint.resolve().await.unwrap(), [addr]);
        assert_eq!(endpoint.to_string(), "[fe80::1%3]:20000");
    }

    // catches a conversion that drops the scope, which names the interface of a link-local address
    #[tokio::test]
    async fn an_ipv6_address_keeps_its_scope() {
        let link_local = "fe80::1".parse().unwrap();
        let addr = SocketAddr::V6(SocketAddrV6::new(link_local, 20000, 0, 3));
        let endpoint = Endpoint::from(addr);
        assert_eq!(endpoint.resolve().await.unwrap(), [addr]);
        assert_eq!(endpoint.to_string(), "[fe80::1%3]:20000");
    }

    // catches an address that is looked up as a name, and a check for a port that refuses IPv6
    #[test]
    fn a_host_is_an_address_or_else_a_name() {
        let addr = |x: &str| Ok(Endpoint::from(x.parse::<SocketAddr>().unwrap()));
        assert_eq!(Endpoint::new("10.0.0.1", 20000), addr("10.0.0.1:20000"));
        assert_eq!(Endpoint::new("::1", 20000), addr("[::1]:20000"));
        assert_eq!(Endpoint::new("rtu.local", 20000), name("rtu.local"));
        assert_eq!(Endpoint::new("fe80::1%eth0", 20000), name("fe80::1%eth0"));
    }

    // catches a missing check, and one for a scope that lets a port or an empty scope through
    #[test]
    fn a_host_that_is_empty_or_has_a_port_is_refused() {
        for host in [
            "",
            "10.0.0.1:20000",
            "rtu.local:20000",
            "[::1]",
            "fe80::1%",
            "fe80::1%eth0:20000",
            "rtu:1%eth0",
        ] {
            assert_eq!(Endpoint::new(host, 20000), refused(host));
        }
    }
}
