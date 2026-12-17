Commercial library by [Step Function I/O](https://stepfunc.io/)

# DNP3 core

The sans-I/O DNP3 (IEEE 1815) master and outstation that the [`dnp3`](https://crates.io/crates/dnp3)
crate runs on [Tokio](https://tokio.rs/). Each role is a full stack, its application layer state
machine with the link and transport layers beneath it, that does no I/O, reads no clock and spawns
nothing, so you can run it on any runtime: Tokio, an embedded executor, or a blocking loop on bare
metal. It's `no_std` with `alloc`; its `std` feature adds the I/O causes of `std::io` and wall time
from `SystemTime`. It logs through the [`tracing`](https://crates.io/crates/tracing) crate when its
`tracing` feature is on, through the [`log`](https://crates.io/crates/log) crate when its `log`
feature is on, and logs nothing with neither. The two features can't be enabled together. The
`dnp3` crate enables `tracing`, so an application of `dnp3` can't also enable `log` here; to send
its logs to `log`, use the `log` feature of the `tracing` crate.

It builds for targets without atomic compare-and-swap, such as Cortex-M0 and M0+ (`thumbv6m`) and
`riscv32imc`, with the `tracing` feature off, since `tracing` needs them. On those targets the
master isn't `Send`: it shares a poll's request with `Rc` instead of `Arc`. They have no threads
to send it to.

When a connection is up, your I/O loop begins a session of the role and calls the session's `poll`
with the time, and the role says the one thing to do next: write the bytes it offers, handle the
input it has ready, read into the space it lends until a deadline, or end the session. The
documentation of the [`driver`][driver] module is the guide to writing that loop.

[`examples/blocking_outstation.rs`][blocking-outstation] and
[`examples/blocking_master.rs`][blocking-master] are each the whole integration in one loop: an
outstation and a master on a blocking TCP socket, using nothing but `std`. Run them with
`cargo run -p dnp3-core --features std --example blocking_outstation` and
`cargo run -p dnp3-core --features std --example blocking_master`.

[driver]: https://docs.rs/dnp3-core/latest/dnp3_core/driver/
[blocking-outstation]: examples/blocking_outstation.rs
[blocking-master]: examples/blocking_master.rs

This crate is for embedded targets and for applications with a runtime or an I/O loop of their own.
Most applications use the `dnp3` crate, which provides TCP, TLS, UDP and serial transports, Tokio
I/O loops that run both roles, the handles that control them, and bindings for C, C++, .NET and
Java.

The minimum supported Rust version is 1.100.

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
