Commercial library by [Step Function I/O](https://stepfunc.io/)

# DNP3 core

The sans-I/O DNP3 (IEEE 1815) master and outstation that the [dnp3] crate runs on
[Tokio](https://tokio.rs/). Each role is a full protocol stack that does no I/O, reads no clock and
spawns nothing, so you can run it on any runtime: Tokio, an embedded executor, or a blocking loop on
bare metal.

Most applications use [dnp3] instead. It runs both roles on Tokio over TCP, TLS, UDP and serial, and
the bindings for C, C++, .NET and Java are built on it.

# Features

- Subset Level 4 master and outstation, plus octet strings and master file transfer, which no subset
  level defines. By design, the outstation refuses one Level 4 request, a WRITE of its maximum transmit
  fragment size (g0v240); the guide's [interoperability page](https://docs.stepfunc.io/dnp3/2.0.0-M1/guide/docs/interop#subset-levels)
  explains why.
- Converts between DNP3 objects and measurement types such as `BinaryInput` and `AnalogInput`
- Zero-copy, zero-allocation parsing of application data
- Written in safe Rust, with sources of panics restricted by lints, and the parsing of data received
  from the network proven panic-free at link time. See the
  [security page](https://docs.stepfunc.io/dnp3/2.0.0-M1/guide/docs/security) of the guide for what is
  enforced and proven.

# Cargo features and targets

It's `no_std` and needs a global allocator. Its Cargo features, none of them on by default:

- **std**: I/O errors from `std::io`, and wall time from `SystemTime`.
- **tracing**: log through the [tracing](https://crates.io/crates/tracing) crate.
- **log**: log through the [log](https://crates.io/crates/log) crate instead. It can't be enabled
  with the tracing feature, which the dnp3 crate enables: to send dnp3's logs to log, enable the
  log feature of the tracing crate, which forwards them when no tracing subscriber is set.

With neither logging feature, nothing is logged.

It builds for targets without atomic compare-and-swap, such as Cortex-M0 and M0+ (thumbv6m) and
riscv32imc, with the tracing feature off. On those targets the master isn't `Send`.

The minimum supported Rust version is 1.100.

# How it runs

When a connection is up, your I/O loop begins a session and calls its `poll` with the time, and
the session says the one thing to do next: write bytes, handle input, wait for input with an optional deadline, or
end the session.

Two examples each run the whole integration in one loop, on a blocking TCP socket, using only the
standard library:

- [`examples/blocking_outstation.rs`][blocking-outstation]
- [`examples/blocking_master.rs`][blocking-master]

```sh
cargo run -p dnp3-core --features std --example blocking_outstation
cargo run -p dnp3-core --features std --example blocking_master
```

[blocking-outstation]: https://github.com/stepfunc/dnp3/blob/2.0.0-M1/dnp3-core/examples/blocking_outstation.rs
[blocking-master]: https://github.com/stepfunc/dnp3/blob/2.0.0-M1/dnp3-core/examples/blocking_master.rs
[dnp3]: https://docs.rs/dnp3/2.0.0-M1

# Where to start

- [`driver`][driver] is the guide to running a master or outstation on your own I/O, and has the
  types the I/O loop works with.
- [`master`][master] has the `Master` and its `Session`, the callbacks of an association
  (`MasterApplication` and `ReadHandler`), and its requests.
- [`outstation`][outstation] has the `Outstation` and its `Session`, its callbacks
  (`OutstationApplication`), and the `database` of points and events it reports.
- [`app`][app] has what both roles share at the application layer: measurements, controls,
  variations, timeouts and retry strategies.
- [`link`][link] has link-layer addresses and settings.
- [`decode`][decode] sets how much of what is sent and received is logged.

[driver]: https://docs.rs/dnp3-core/latest/dnp3_core/driver/
[master]: https://docs.rs/dnp3-core/latest/dnp3_core/master/
[outstation]: https://docs.rs/dnp3-core/latest/dnp3_core/outstation/
[app]: https://docs.rs/dnp3-core/latest/dnp3_core/app/
[link]: https://docs.rs/dnp3-core/latest/dnp3_core/link/
[decode]: https://docs.rs/dnp3-core/latest/dnp3_core/decode/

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
