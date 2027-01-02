Commercial library by [Step Function I/O](https://stepfunc.io/)

# DNP3 core

A DNP3 (IEEE 1815) master and outstation, both with a [sans-I/O](https://sans-io.readthedocs.io/)
API: the library implements the protocol, and your code does the I/O. It never touches a socket,
reads a clock or spawns a task, so it runs anywhere: on Tokio, on an embedded executor, or in a
blocking loop on bare metal.

Most applications use [dnp3] instead. It runs this crate on [Tokio](https://tokio.rs/) over
TCP, TLS, UDP and serial, and the bindings for C, C++, .NET and Java are built on it.

# Features

- [Subset Level 4](https://docs.stepfunc.io/dnp3/2.0.0-M1/guide/docs/interop#subset-levels) master
  and outstation, plus octet strings and master file transfer
- Converts between DNP3 objects and measurement types such as `BinaryInput` and `AnalogInput`
- Zero-copy, zero-allocation parsing of application data
- `no_std`, with buffers allocated once at startup. Polling, event reporting and time
  synchronization don't allocate after that
- Written in safe Rust, with sources of panics restricted by lints, and the parsing of data received
  from the network proven panic-free at link time. See the
  [security page](https://docs.stepfunc.io/dnp3/2.0.0-M1/guide/docs/security) of the guide for what is
  enforced and proven.

# Cargo features and targets

The crate is `no_std`. These Cargo features are on by default:

- **master**: the master.
- **outstation**: the outstation.
- **device-attributes**: device attributes (group 0), which describe a device, such as its
  manufacturer and serial number. Without it, they are objects the crate doesn't know: an outstation
  refuses a request that names one, and a master can't write them, and fails a request whose
  response carries one.
- **double-bit-inputs**: double-bit binary inputs (groups 3 and 4) as points of an outstation.
  Without it, a request that names them is answered as for any object the outstation doesn't have. A
  master reads them either way.
- **file-transfer**: file transfer (group 70), with which a master reads, writes and lists the files
  of an outstation. Without it, a master has no file requests, and file objects are ones the crate
  doesn't know. A `MasterApplication` still names a `FileReader`: use `NoReader`.
- **frozen-counters**: frozen counters (groups 21 and 23) as points of an outstation, and the
  functions that freeze counters. Without it, an outstation refuses every freeze as a function it
  doesn't support, and never calls `OutstationApplication::freeze_counter`. Keep it if the
  application freezes counters itself. A master reads and freezes counters either way.

A build needs a master, an outstation or both. To leave out the rest, turn off the default features
and enable the ones the program uses.

These are off by default:

- **blocking**: the application's callbacks, and the `handle` that calls them, are plain functions
  instead of async ones, for a program without an async executor. It makes the code smaller and uses
  less stack. Cargo enables a feature for the whole build, so a program can't use this together with
  a crate that needs the async callbacks, such as [dnp3].
- **std**: I/O errors from `std::io`, and wall time from `SystemTime`.
- **tracing**: log through the [tracing](https://crates.io/crates/tracing) crate.
- **log**: log through the [log](https://crates.io/crates/log) crate instead. It can't be enabled
  with the tracing feature, which the dnp3 crate enables: to send dnp3's logs to log, enable the
  log feature of the tracing crate, which forwards them when no tracing subscriber is set.

With neither logging feature, nothing is logged.

It builds for targets without atomic compare-and-swap, such as Cortex-M0 and M0+ (thumbv6m) and
riscv32imc, with the tracing feature off. On those targets the master, the outstation and its
`Database` aren't `Send`.

The minimum supported Rust version is 1.100.

# Memory

The crate uses `alloc`, so your program provides a global allocator. Buffers, queues and the event
buffer are allocated at fixed sizes when you create a master or outstation, and the rest of the setup
is adding its associations, polls and points. Once running, these are what still allocate:

- Octet strings, when your application creates one to update a point
- Device attributes the master writes to the outstation
- Some of the requests your application makes of the master, such as commands and file transfers

# How it runs

When a connection is up, your I/O loop begins a session and calls its `poll` with the time, and
the session says the one thing to do next: write bytes, handle input, wait for input with an optional deadline, or
end the session.

Two examples each run the whole integration in one loop, on a blocking TCP socket, using only the
standard library:

- [`examples/blocking_outstation.rs`][blocking-outstation]
- [`examples/blocking_master.rs`][blocking-master]

```sh
cargo run -p dnp3-core --features std,blocking --example blocking_outstation
cargo run -p dnp3-core --features std,blocking --example blocking_master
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
