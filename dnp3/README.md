Commercial library by [Step Function I/O](https://stepfunc.io/)

# DNP3

A Subset Level 3 DNP3 (IEEE 1815) master and outstation for [Tokio](https://tokio.rs/). It runs the
protocol stack of [dnp3-core] and adds what a Tokio application needs: TCP, TLS, UDP and serial
transports, the tasks that run each channel and reconnect it, servers that route each connection to
its channel, and the handles that control them. The
[bindings](https://stepfunc.io/products/libraries/dnp3/) for C, C++, .NET and Java are built on it.

[dnp3-core] describes what the protocol stack supports and how its parsing of data received from the
network is checked. dnp3 re-exports the dnp3-core types its API uses, so an application depends on dnp3
alone. Use dnp3-core directly only to run a master or outstation on a runtime or an I/O loop of your own.
The guide's [security page](https://docs.stepfunc.io/dnp3/2.0.0-M1/guide/docs/security) covers both
crates.

# Features

- Mutually authenticated TLS through [rustls](https://github.com/rustls/rustls), not OpenSSL
- Fully asynchronous: each channel is a task, not a thread
- Officially supported on Windows x64 and Linux x64, AArch64, ARMv7 and ARMv6, and unofficially on
  Windows x86, Linux x86, macOS and FreeBSD
- Logs through [tracing](https://crates.io/crates/tracing): this crate under `dnp3` targets and the
  protocol stack under `dnp3_core` ones, so each can have its own level, e.g.
  `dnp3=info,dnp3_core=debug`

# Cargo features

Both are on by default:
- **tls**: TLS, with [aws-lc-rs](https://crates.io/crates/aws-lc-rs) for cryptography
- **serial**: serial ports

The minimum supported Rust version is 1.100.

# Where to start

- A master: [`MasterBuilder`] builds one on a TCP or TLS client or a serial port, and
  [`UdpMasterBuilder`] one on UDP. [`tcp::MasterServer`] accepts the connections of outstations
  that connect to their master.
- An outstation: [`OutstationBuilder`] builds a channel of one or more outstations on a TCP or TLS
  client, a serial port or UDP. [`tcp::Server`] accepts the connections of masters, over TCP or
  TLS, and routes each to a channel.
- The [examples] are a master and an outstation for every transport, and a master server over TCP. The
  [guide] explains the library's concepts and configuration.

A channel starts disabled: run its task and enable it.

[`MasterBuilder`]: https://docs.rs/dnp3/2.0.0-M1/dnp3/master/struct.MasterBuilder.html
[`UdpMasterBuilder`]: https://docs.rs/dnp3/2.0.0-M1/dnp3/master/struct.UdpMasterBuilder.html
[`tcp::MasterServer`]: https://docs.rs/dnp3/2.0.0-M1/dnp3/tcp/struct.MasterServer.html
[`OutstationBuilder`]: https://docs.rs/dnp3/2.0.0-M1/dnp3/outstation/struct.OutstationBuilder.html
[`tcp::Server`]: https://docs.rs/dnp3/2.0.0-M1/dnp3/tcp/struct.Server.html
[dnp3-core]: https://docs.rs/dnp3-core
[examples]: https://github.com/stepfunc/dnp3/tree/2.0.0-M1/examples
[guide]: https://docs.stepfunc.io/dnp3/2.0.0-M1/guide/

# License

This crate is made available under a non-commercial / non-production license.
Refer to [`LICENSE.txt`](https://raw.githubusercontent.com/stepfunc/dnp3/main/LICENSE.txt) for the terms
of this non-commercial license.

This software is publicly available, but is not "open source".
__You must purchase a commercial license to use this software for profit.__

Please inquire about commercial licensing on our website:

[https://stepfunc.io/contact/](https://stepfunc.io/contact/)

### AI-assisted development

Subject to the applicable license, AI assistants are welcome for evaluating, integrating, debugging,
and testing this library and for authorized maintenance. Section 2.6 prohibits using the library,
its source, documentation, tests, binaries, or derived materials to design, develop, specify, test,
validate, or improve any other implementation of a protocol it implements, including through
requirement extraction or use as a reference, oracle, or test peer. This applies regardless of
commercial, open-source, private, or competitive status, subject to the exceptions in the agreement.
The license does not permit redistributing the software, including sending it to an AI service for
any of those purposes. Text and data mining rights, including for AI training, are reserved subject
to the permissions and exceptions stated in Section 3.3. This summary does not amend the license.
The `LICENSE.txt` included with each release governs that release; the latest versions are
[`LICENSE.txt`](https://github.com/stepfunc/dnp3/blob/main/LICENSE.txt) and
[`AGENTS.md`](https://github.com/stepfunc/dnp3/blob/main/AGENTS.md).
