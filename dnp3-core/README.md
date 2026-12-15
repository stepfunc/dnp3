Commercial library by [Step Function I/O](https://stepfunc.io/)

# DNP3 core

The sans-I/O DNP3 (IEEE 1815) master and outstation that the [dnp3](https://crates.io/crates/dnp3)
crate runs on [Tokio](https://tokio.rs/). Each role is a full protocol stack that does no I/O,
reads no clock and spawns nothing, so you can run it on any runtime: Tokio, an embedded executor,
or a blocking loop on bare metal.

It's `no_std` and needs a global allocator. Its Cargo features:

- **std**: I/O errors from `std::io`, and wall time from `SystemTime`.
- **tracing**: log through the [tracing](https://crates.io/crates/tracing) crate.
- **log**: log through the [log](https://crates.io/crates/log) crate instead. It can't be enabled
  with the tracing feature, which the dnp3 crate enables: to send dnp3's logs to log, enable the
  log feature of the tracing crate.

With neither logging feature, nothing is logged.

It builds for targets without atomic compare-and-swap, such as Cortex-M0 and M0+ (thumbv6m) and
riscv32imc, with the tracing feature off. On those targets the master isn't `Send`.

When a connection is up, your I/O loop begins a session and calls its `poll` with the time, and
the session says the one thing to do next: write bytes, handle input, read until a deadline, or
end the session.

Two examples each run the whole integration in one loop, on a blocking TCP socket, using only the
standard library:

- [`examples/blocking_outstation.rs`][blocking-outstation]
- [`examples/blocking_master.rs`][blocking-master]

```sh
cargo run -p dnp3-core --features std --example blocking_outstation
cargo run -p dnp3-core --features std --example blocking_master
```

[blocking-outstation]: examples/blocking_outstation.rs
[blocking-master]: examples/blocking_master.rs

This crate is for embedded targets and for applications with a runtime or an I/O loop of their own.
Most applications use the dnp3 crate, which provides TCP, TLS, UDP and serial transports, Tokio
I/O loops that run both roles, the handles that control them, and bindings for C, C++, .NET and
Java.

The minimum supported Rust version is 1.100.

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
